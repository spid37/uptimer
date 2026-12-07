mod api;
mod checkers;
mod db;
mod notify;
mod scheduler;
mod state;

use serde::Deserialize;
use state::{AppState, Smtp};
use std::{collections::HashMap, env, sync::Arc, sync::Mutex, time::Duration};

#[derive(Deserialize, Default)]
struct Seed {
    #[serde(default)]
    monitor: Vec<db::MonitorInput>,
}

/// Import monitors from a TOML file; existing names are left untouched so UI edits survive restarts.
async fn seed(pool: &sqlx::SqlitePool, path: &str) -> anyhow::Result<()> {
    let Ok(text) = std::fs::read_to_string(path) else { return Ok(()) };
    let seed: Seed = toml::from_str(&text)?;
    let existing: Vec<String> = db::list_monitors(pool).await?.into_iter().map(|m| m.name).collect();
    for m in seed.monitor {
        if let Err(e) = m.validate() {
            tracing::warn!("skipping seed monitor '{}': {e}", m.name);
        } else if !existing.contains(&m.name.trim().to_string()) {
            db::insert_monitor(pool, &m).await?;
            tracing::info!("seeded monitor '{}'", m.name);
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();

    let bind = env::var("UPTIMER_BIND").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let db_url = env::var("UPTIMER_DB").unwrap_or_else(|_| "sqlite://data/uptimer.db".into());
    if let Some(dir) = db_url.strip_prefix("sqlite://").and_then(|p| std::path::Path::new(p).parent()) {
        std::fs::create_dir_all(dir)?;
    }
    let token = env::var("UPTIMER_TOKEN").ok().filter(|t| !t.is_empty());
    if token.is_none() {
        tracing::warn!("UPTIMER_TOKEN is not set: the API accepts writes from anyone who can reach it");
    }
    let smtp = match (env::var("UPTIMER_SMTP_URL"), env::var("UPTIMER_SMTP_FROM")) {
        (Ok(url), Ok(from)) if !url.is_empty() && !from.is_empty() => Some(Smtp { url, from }),
        _ => None,
    };

    let pool = db::connect(&db_url).await?;
    seed(&pool, &env::var("UPTIMER_SEED").unwrap_or_else(|_| "monitors.toml".into())).await?;

    let state = Arc::new(AppState {
        pool,
        http: reqwest::Client::builder().user_agent("uptimer/0.1").build()?,
        token,
        smtp,
        retention_days: env::var("UPTIMER_RETENTION_DAYS").ok().and_then(|v| v.parse().ok()).unwrap_or(90),
        tasks: Mutex::new(HashMap::new()),
    });

    scheduler::start_all(&state).await?;

    let prune_state = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            let cutoff = db::now() - prune_state.retention_days * 86_400;
            match db::prune_checks(&prune_state.pool, cutoff).await {
                Ok(n) if n > 0 => tracing::info!("pruned {n} old checks"),
                Ok(_) => {}
                Err(e) => tracing::error!("pruning failed: {e}"),
            }
        }
    });

    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!("listening on http://{bind}");
    axum::serve(listener, api::router(state)).with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    }).await?;
    Ok(())
}

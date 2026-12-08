mod api;
mod badge;
mod checkers;
mod config;
mod db;
mod notify;
mod scheduler;
mod state;

use config::SmtpCfg;
use state::AppState;
use std::{collections::HashMap, env, path::{Path, PathBuf}, process::exit, sync::Arc, sync::Mutex, time::Duration};

/// Fallback SMTP settings from the environment when channels.json has no "smtp" block.
fn env_smtp() -> Option<SmtpCfg> {
    match (env::var("UPTIMER_SMTP_URL"), env::var("UPTIMER_SMTP_FROM")) {
        (Ok(url), Ok(from)) if !url.is_empty() && !from.is_empty() => Some(SmtpCfg { url, from }),
        _ => None,
    }
}

fn load_or_exit(dir: &Path) -> config::Config {
    match config::load(dir, env_smtp()) {
        Ok(cfg) => cfg,
        Err(errors) => {
            eprintln!("Invalid configuration in {} ({} error(s)):", dir.display(), errors.len());
            for e in &errors {
                eprintln!("  - {e}");
            }
            exit(1);
        }
    }
}

/// Docker/Swarm stop containers with SIGTERM. As PID 1 the process ignores it unless handled, which meant a
/// 10s wait and then SIGKILL (exit 137) on every redeploy.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("shutting down");
}

/// GET /healthz on the loopback address the server binds to (port taken from UPTIMER_BIND).
fn healthcheck() -> bool {
    use std::io::{Read, Write};
    let port = env::var("UPTIMER_BIND").ok().and_then(|b| b.rsplit(':').next().and_then(|p| p.parse::<u16>().ok())).unwrap_or(8080);
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(3)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    if s.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n").is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf).unwrap_or(0);
    buf[..n].starts_with(b"HTTP/1.1 200") || buf[..n].starts_with(b"HTTP/1.0 200")
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let dir_arg = args.iter().position(|a| a == "--dir").and_then(|i| args.get(i + 1));
    let dir = PathBuf::from(
        dir_arg.cloned().or_else(|| env::var("UPTIMER_CONFIG_DIR").ok()).unwrap_or_else(|| "config".into()),
    );

    // `uptimer healthcheck`: for the container HEALTHCHECK (the slim image has no curl). Exit 0 if /healthz answers 200.
    if args.first().map(String::as_str) == Some("healthcheck") {
        exit(if healthcheck() { 0 } else { 1 });
    }

    // `uptimer validate [--dir PATH]`: check the config files and exit (0 = valid, 1 = invalid).
    if args.first().map(String::as_str) == Some("validate") {
        let cfg = load_or_exit(&dir);
        println!("OK: {} monitors, {} channels in {}", cfg.monitors.len(), cfg.channels.len(), dir.display());
        return Ok(());
    }

    tracing_subscriber::fmt().init();

    // Validate before touching the database: a bad config must stop the deploy, not silently monitor nothing.
    let cfg = load_or_exit(&dir);
    if cfg.channels.is_empty() {
        tracing::warn!("no notification channels configured: outages will be recorded but nobody will be alerted");
    }

    let bind = env::var("UPTIMER_BIND").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let db_url = env::var("UPTIMER_DB").unwrap_or_else(|_| "sqlite://data/uptimer.db".into());
    if let Some(parent) = db_url.strip_prefix("sqlite://").and_then(|p| std::path::Path::new(p).parent()) {
        std::fs::create_dir_all(parent)?;
    }

    let pool = db::connect(&db_url).await?;
    let report = db::sync_config(&pool, &cfg).await?;
    tracing::info!(
        "config loaded from {}: {} monitors ({} added, {} updated, {} archived), {} channels",
        dir.display(),
        cfg.monitors.len(),
        report.added,
        report.updated,
        report.archived,
        cfg.channels.len()
    );

    let state = Arc::new(AppState {
        pool,
        // The default client has no timeout; a hung webhook would otherwise stall alerting indefinitely.
        // Monitor checks set their own per-request timeout, which overrides this.
        http: reqwest::Client::builder().user_agent("uptimer/0.1").timeout(Duration::from_secs(15)).build()?,
        smtp: cfg.smtp.clone(),
        retention_days: env::var("UPTIMER_RETENTION_DAYS").ok().and_then(|v| v.parse().ok()).unwrap_or(90),
        tasks: Mutex::new(HashMap::new()),
        badge_cache: Mutex::new(HashMap::new()),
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
    axum::serve(listener, api::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

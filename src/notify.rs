use crate::{db, db::Channel, db::Monitor, state::AppState};
use anyhow::{Context, bail};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

pub enum Event {
    Down { reason: String },
    Recovered { downtime_secs: i64 },
    VersionChanged { from: String, to: String },
}

fn human(secs: i64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m {}s", s / 60, s % 60),
        s => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

fn render(m: &Monitor, e: &Event) -> (String, String) {
    match e {
        Event::Down { reason } => (
            format!("[DOWN] {}", m.name),
            format!("🔴 {} is DOWN\n{} ({})\nReason: {}", m.name, m.target, m.kind, reason),
        ),
        Event::Recovered { downtime_secs } => (
            format!("[UP] {}", m.name),
            format!("🟢 {} is back UP after {}\n{} ({})", m.name, human(*downtime_secs), m.target, m.kind),
        ),
        Event::VersionChanged { from, to } => (
            format!("[DEPLOY] {}", m.name),
            format!("🔄 {} version changed\n{} → {}", m.name, from, to),
        ),
    }
}

/// Fan an event out to every enabled channel. Failures are logged, never fatal.
pub async fn dispatch(state: &AppState, m: &Monitor, e: Event) {
    let (subject, body) = render(m, &e);
    let channels = match db::list_channels(&state.pool).await {
        Ok(c) => c,
        Err(err) => {
            tracing::error!("loading channels failed: {err}");
            return;
        }
    };
    let wanted = |c: &Channel| c.enabled && m.channels.as_ref().is_none_or(|names| names.contains(&c.name));
    for c in channels.into_iter().filter(wanted) {
        // Bounded so one hung channel can neither stall the probe loop nor starve the other channels.
        match tokio::time::timeout(std::time::Duration::from_secs(30), send(state, &c, &subject, &body)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::error!(channel = %c.name, "notification failed: {err:#}"),
            Err(_) => tracing::error!(channel = %c.name, "notification timed out"),
        }
    }
}

async fn send(state: &AppState, c: &Channel, subject: &str, body: &str) -> anyhow::Result<()> {
    match c.kind.as_str() {
        "discord" => post(state, &c.target, serde_json::json!({ "content": body, "allowed_mentions": { "parse": [] } })).await,
        "slack" => post(state, &c.target, serde_json::json!({ "text": body })).await,
        "email" => email(state, &c.target, subject, body).await,
        other => bail!("unknown channel kind '{other}'"),
    }
}

async fn post(state: &AppState, url: &str, payload: serde_json::Value) -> anyhow::Result<()> {
    // reqwest errors embed the full URL, and webhook URLs are secrets: strip it before it reaches logs.
    let resp = state.http.post(url).json(&payload).send().await.map_err(|e| e.without_url())?;
    resp.error_for_status().map_err(|e| e.without_url()).context("webhook rejected")?;
    Ok(())
}

async fn email(state: &AppState, to: &str, subject: &str, body: &str) -> anyhow::Result<()> {
    let smtp = state.smtp.as_ref().context("SMTP is not configured (set UPTIMER_SMTP_URL and UPTIMER_SMTP_FROM)")?;
    let msg = Message::builder()
        .from(smtp.from.parse().context("invalid UPTIMER_SMTP_FROM")?)
        .to(to.parse().context("invalid recipient address")?)
        .subject(subject)
        .body(body.to_string())?;
    AsyncSmtpTransport::<Tokio1Executor>::from_url(&smtp.url)?.build().send(msg).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    async fn state() -> AppState {
        let path = std::env::temp_dir().join(format!("uptimer-notify-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        AppState {
            pool: db::connect(&format!("sqlite://{}", path.display())).await.unwrap(),
            http: reqwest::Client::new(),
            smtp: None,
            retention_days: 90,
            tasks: Mutex::new(Default::default()),
            badge_cache: Default::default(),
        }
    }

    #[tokio::test]
    async fn webhook_errors_never_contain_the_secret_url() {
        let st = state().await;

        // Connection refused.
        let e = post(&st, "http://127.0.0.1:1/hooks/SECRET-TOKEN", serde_json::json!({})).await.unwrap_err();
        let msg = format!("{e:#}");
        assert!(!msg.contains("SECRET-TOKEN") && !msg.contains("127.0.0.1"), "{msg}");

        // HTTP error status.
        let app = axum::Router::new().route("/hooks/SECRET-TOKEN", axum::routing::post(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hooks/SECRET-TOKEN", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let e = post(&st, &url, serde_json::json!({})).await.unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("500") && !msg.contains("SECRET-TOKEN"), "{msg}");
    }
}

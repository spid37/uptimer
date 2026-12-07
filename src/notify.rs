use crate::{db, db::Channel, db::Monitor, state::AppState};
use anyhow::{Context, bail};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

pub enum Event {
    Down { reason: String },
    Recovered { downtime_secs: i64 },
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
    for c in channels.into_iter().filter(|c| c.enabled) {
        if let Err(err) = send(state, &c, &subject, &body).await {
            tracing::error!(channel = %c.name, "notification failed: {err:#}");
        }
    }
}

pub async fn send(state: &AppState, c: &Channel, subject: &str, body: &str) -> anyhow::Result<()> {
    match c.kind.as_str() {
        "discord" => post(state, &c.target, serde_json::json!({ "content": body })).await,
        "slack" => post(state, &c.target, serde_json::json!({ "text": body })).await,
        "email" => email(state, &c.target, subject, body).await,
        other => bail!("unknown channel kind '{other}'"),
    }
}

async fn post(state: &AppState, url: &str, payload: serde_json::Value) -> anyhow::Result<()> {
    state.http.post(url).json(&payload).send().await?.error_for_status().context("webhook rejected")?;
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

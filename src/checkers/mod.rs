mod grpc;
mod http;
mod icmp;
mod tcp;

pub use http::parse_status_spec;

use crate::db::Monitor;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct CheckResult {
    pub ok: bool,
    pub latency_ms: Option<i64>,
    pub error: Option<String>,
    /// Version the service reported (http monitors with version tracking). Informational only.
    pub version: Option<String>,
}

impl CheckResult {
    pub fn up(start: Instant) -> Self {
        Self { ok: true, latency_ms: Some(start.elapsed().as_millis() as i64), error: None, version: None }
    }
    pub fn down(msg: impl Into<String>) -> Self {
        Self { ok: false, latency_ms: None, error: Some(msg.into()), version: None }
    }
}

pub async fn run(client: &reqwest::Client, m: &Monitor) -> CheckResult {
    let timeout = Duration::from_secs(m.timeout_s.max(1) as u64);
    // Outer timeout is a backstop so a misbehaving checker can never stall the schedule.
    let fut = async {
        match m.kind.as_str() {
            "http" => http::check(client, m, timeout).await,
            "tcp" => tcp::check(&m.target, timeout).await,
            "icmp" => icmp::check(&m.target, timeout).await,
            "grpc" => grpc::check(m, timeout).await,
            other => CheckResult::down(format!("unknown monitor kind '{other}'")),
        }
    };
    let mut r = match tokio::time::timeout(timeout + Duration::from_secs(2), fut).await {
        Ok(r) => r,
        Err(_) => CheckResult::down("check timed out"),
    };
    // Error text can come from the remote end (e.g. a gRPC status message). It is stored, logged, shown on the
    // public dashboard and sent to chat, so strip control characters (log forging) and bound the length.
    if let Some(e) = r.error.take() {
        r.error = Some(sanitize(&e));
    }
    // A version is only meaningful alongside a successful check.
    if !r.ok {
        r.version = None;
    }
    r
}

fn sanitize(s: &str) -> String {
    let clean: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if clean.chars().count() > 300 { clean.chars().take(300).collect::<String>() + "…" } else { clean }
}

#[cfg(test)]
mod sanitize_tests {
    #[test]
    fn strips_control_chars_and_truncates() {
        assert_eq!(super::sanitize("a\nb\r\x1b[31mc"), "a b  [31mc");
        assert_eq!(super::sanitize(&"x".repeat(500)).chars().count(), 301);
    }
}

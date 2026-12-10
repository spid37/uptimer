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

/// What the public dashboard shows instead of the raw error: one of a fixed set of strings, so nothing the target or
/// a library says (IPs, hostnames, TLS details, remote messages) can leak. The only copied text is a status code,
/// and only digits are taken from it.
pub fn public_category(detail: &str) -> String {
    let d = detail.to_ascii_lowercase();
    if let Some(rest) = d.strip_prefix("unexpected status ") {
        let code: String = rest.chars().take_while(|c| c.is_ascii_digit()).take(3).collect();
        if !code.is_empty() {
            return format!("HTTP {code}");
        }
    }
    let has = |ks: &[&str]| ks.iter().any(|k| d.contains(k));
    let c = if has(&["timed out", "timeout", "deadline"]) {
        "Timed out"
    } else if has(&["dns", "lookup", "resolve", "name or service", "no such host"]) {
        "DNS lookup failed"
    } else if has(&["tls", "ssl", "certificate", "handshake"]) {
        "TLS error"
    } else if d.starts_with("expected keyword") {
        "Expected content not found"
    } else if d.starts_with("health status") {
        "Service not serving"
    } else if has(&["connect", "refused", "reset", "unreachable", "broken pipe"]) {
        "Connection failed"
    } else {
        "Check failed"
    };
    c.to_string()
}

fn sanitize(s: &str) -> String {
    let clean: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if clean.chars().count() > 300 { clean.chars().take(300).collect::<String>() + "…" } else { clean }
}

#[cfg(test)]
mod sanitize_tests {
    #[test]
    fn public_category_is_a_fixed_safe_set() {
        use super::public_category as c;
        assert_eq!(c("unexpected status 503 (expected 200-299)"), "HTTP 503");
        assert_eq!(c("check timed out"), "Timed out");
        assert_eq!(c("connect timed out"), "Timed out");
        assert_eq!(
            c("connection failed: error trying to connect: tcp connect error: Connection refused (os error 111) 10.0.0.9:5432"),
            "Connection failed"
        );
        assert_eq!(c("DNS lookup failed: failed to lookup address information for db.internal"), "DNS lookup failed");
        assert_eq!(c("connection failed: invalid peer certificate: UnknownIssuer"), "TLS error");
        assert_eq!(c("expected keyword not found in response"), "Expected content not found");
        assert_eq!(c("health status NOT_SERVING"), "Service not serving");
        assert_eq!(c("health RPC failed: Unknown secret-from-remote"), "Check failed");
        for leaky in ["10.0.0.9", "db.internal", "secret-from-remote", "5432"] {
            for d in [
                "connection failed: refused 10.0.0.9:5432",
                "DNS lookup failed: db.internal",
                "health RPC failed: Unknown secret-from-remote",
            ] {
                assert!(!c(d).contains(leaky), "{d}");
            }
        }
    }

    #[test]
    fn strips_control_chars_and_truncates() {
        assert_eq!(super::sanitize("a\nb\r\x1b[31mc"), "a b  [31mc");
        assert_eq!(super::sanitize(&"x".repeat(500)).chars().count(), 301);
    }
}

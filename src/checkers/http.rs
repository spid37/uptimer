use super::CheckResult;
use crate::db::Monitor;
use std::time::{Duration, Instant};

/// config: { "method": "GET", "expected_status": "200-399", "keyword": "ok" }
pub async fn check(client: &reqwest::Client, m: &Monitor, timeout: Duration) -> CheckResult {
    let method = m.config.get("method").and_then(|v| v.as_str()).unwrap_or("GET");
    let method = match reqwest::Method::from_bytes(method.to_uppercase().as_bytes()) {
        Ok(m) => m,
        Err(_) => return CheckResult::down("invalid HTTP method in config"),
    };
    let expected = m.config.get("expected_status").and_then(|v| v.as_str()).unwrap_or("200-399");
    let keyword = m.config.get("keyword").and_then(|v| v.as_str()).filter(|k| !k.is_empty());

    let start = Instant::now();
    let resp = match client.request(method, &m.target).timeout(timeout).send().await {
        Ok(r) => r,
        Err(e) => return CheckResult::down(describe(&e)),
    };
    let status = resp.status().as_u16();
    if !status_matches(expected, status) {
        return CheckResult::down(format!("unexpected status {status} (expected {expected})"));
    }
    if let Some(kw) = keyword {
        match resp.text().await {
            Ok(body) if body.contains(kw) => {}
            Ok(_) => return CheckResult::down(format!("keyword '{kw}' not found in response")),
            Err(e) => return CheckResult::down(format!("reading body failed: {e}")),
        }
    }
    CheckResult::up(start)
}

/// Render the error with its full cause chain; reqwest's top-level message
/// alone ("builder error", "error sending request") hides the real reason.
fn describe(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        return "request timed out".into();
    }
    let mut msg = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(cause) = source {
        msg.push_str(": ");
        msg.push_str(&cause.to_string());
        source = cause.source();
    }
    if e.is_connect() { format!("connection failed: {msg}") } else { msg }
}

/// Accepts "200", "200-399", or a comma separated mix such as "200-299,401".
fn status_matches(spec: &str, status: u16) -> bool {
    spec.split(',').any(|part| {
        let part = part.trim();
        match part.split_once('-') {
            Some((lo, hi)) => matches!((lo.trim().parse::<u16>(), hi.trim().parse::<u16>()),
                (Ok(lo), Ok(hi)) if (lo..=hi).contains(&status)),
            None => part.parse::<u16>().is_ok_and(|s| s == status),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::status_matches;

    #[test]
    fn status_specs() {
        assert!(status_matches("200-399", 204));
        assert!(!status_matches("200-399", 500));
        assert!(status_matches("200-299,401", 401));
        assert!(status_matches("200", 200));
        assert!(!status_matches("garbage", 200));
    }
}

#[cfg(test)]
mod error_tests {
    #[tokio::test]
    async fn builder_error_includes_cause() {
        let err = reqwest::Client::new().get("s3r.dev").send().await.unwrap_err();
        let msg = super::describe(&err);
        assert!(msg.contains("relative URL without a base"), "got: {msg}");
    }
}

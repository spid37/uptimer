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
        Err(e) => return CheckResult::down(describe(e)),
    };
    let status = resp.status().as_u16();
    if !status_matches(expected, status) {
        return CheckResult::down(format!("unexpected status {status} (expected {expected})"));
    }
    if let Some(kw) = keyword {
        // Read at most 1 MiB: a misbehaving endpoint must not be able to exhaust memory.
        let mut resp = resp;
        let mut body = Vec::new();
        loop {
            match resp.chunk().await {
                Ok(Some(c)) => {
                    body.extend_from_slice(&c);
                    if body.len() >= 1 << 20 || String::from_utf8_lossy(&body).contains(kw) {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => return CheckResult::down(format!("reading body failed: {}", e.without_url())),
            }
        }
        if !String::from_utf8_lossy(&body).contains(kw) {
            return CheckResult::down(format!("keyword '{kw}' not found in response"));
        }
    }
    CheckResult::up(start)
}

/// Render the error with its full cause chain; reqwest's top-level message
/// alone ("builder error", "error sending request") hides the real reason.
fn describe(e: reqwest::Error) -> String {
    // reqwest embeds the request URL in its message; monitor URLs may carry tokens and this text is public.
    let e = e.without_url();
    if e.is_timeout() {
        return "request timed out".into();
    }
    let mut msg = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(cause) = source {
        msg.push_str(": ");
        msg.push_str(&cause.to_string());
        source = cause.source();
    }
    if e.is_connect() { format!("connection failed: {msg}") } else { msg }
}

/// Parse "200", "200-399", or a comma separated mix such as "200-299,401" into inclusive ranges.
pub fn parse_status_spec(spec: &str) -> Result<Vec<(u16, u16)>, String> {
    let mut out = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        let num = |s: &str| s.trim().parse::<u16>().map_err(|_| format!("invalid status code in '{part}'"));
        match part.split_once('-') {
            Some((lo, hi)) => {
                let (lo, hi) = (num(lo)?, num(hi)?);
                if lo > hi {
                    return Err(format!("range '{part}' is backwards"));
                }
                out.push((lo, hi));
            }
            None => {
                let s = num(part)?;
                out.push((s, s));
            }
        }
    }
    Ok(out)
}

fn status_matches(spec: &str, status: u16) -> bool {
    parse_status_spec(spec).is_ok_and(|ranges| ranges.iter().any(|(lo, hi)| (*lo..=*hi).contains(&status)))
}

#[cfg(test)]
mod tests {
    use super::{parse_status_spec, status_matches};

    #[test]
    fn status_specs() {
        assert!(status_matches("200-399", 204));
        assert!(!status_matches("200-399", 500));
        assert!(status_matches("200-299,401", 401));
        assert!(status_matches("200", 200));
        assert!(!status_matches("garbage", 200));
        assert!(parse_status_spec("200-399,404").is_ok());
        assert!(parse_status_spec("2xx").is_err());
        assert!(parse_status_spec("300-200").is_err());
        assert!(parse_status_spec("").is_err());
    }
}

#[cfg(test)]
mod error_tests {
    #[tokio::test]
    async fn builder_error_includes_cause() {
        let err = reqwest::Client::new().get("s3r.dev").send().await.unwrap_err();
        let msg = super::describe(err);
        assert!(msg.contains("relative URL without a base"), "got: {msg}");
    }
}

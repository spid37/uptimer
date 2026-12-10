use super::CheckResult;
use crate::db::Monitor;
use std::time::{Duration, Instant};

/// config: { "method": "GET", "expected_status": "200-399", "keyword": "ok", "version_url": "https://x/version", "version_field": "build.version" }
pub async fn check(client: &reqwest::Client, m: &Monitor, timeout: Duration) -> CheckResult {
    let method = m.config.get("method").and_then(|v| v.as_str()).unwrap_or("GET");
    let method = match reqwest::Method::from_bytes(method.to_uppercase().as_bytes()) {
        Ok(m) => m,
        Err(_) => return CheckResult::down("invalid HTTP method in config"),
    };
    let expected = m.config.get("expected_status").and_then(|v| v.as_str()).unwrap_or("200-399");
    let keyword = m.config.get("keyword").and_then(|v| v.as_str()).filter(|k| !k.is_empty());

    let version_url = m.config.get("version_url").and_then(|v| v.as_str());
    let version_field = m.config.get("version_field").and_then(|v| v.as_str());
    // With no version_url the version comes from the main response, so its body must be read in full.
    let version_from_main = version_url.is_none() && version_field.is_some();

    let start = Instant::now();
    let mut resp = match client.request(method, &m.target).timeout(timeout).send().await {
        Ok(r) => r,
        Err(e) => return CheckResult::down(describe(e)),
    };
    let status = resp.status().as_u16();
    if !status_matches(expected, status) {
        return CheckResult::down(format!("unexpected status {status} (expected {expected})"));
    }
    let mut main_body = Vec::new();
    if keyword.is_some() || version_from_main {
        // Early exit on the keyword is only allowed when nothing else needs the whole body.
        let stop_on = if version_from_main { None } else { keyword };
        match read_body(&mut resp, MAX_BODY, stop_on).await {
            Ok(b) => main_body = b,
            Err(e) if keyword.is_some() => return CheckResult::down(format!("reading body failed: {}", e.without_url())),
            Err(_) => {} // only the version was wanted: a body hiccup must not fail the check
        }
        if let Some(kw) = keyword
            && !String::from_utf8_lossy(&main_body).contains(kw)
        {
            // The keyword is config and error text is public, so it is not echoed.
            return CheckResult::down("expected keyword not found in response");
        }
    }
    let mut result = CheckResult::up(start);
    if let Some(url) = version_url {
        // Only the time the check has left: a slow version endpoint must never push a healthy check past the
        // outer timeout in `checkers::run` and turn it into "check timed out".
        let left = timeout.saturating_sub(start.elapsed());
        if !left.is_zero() {
            result.version = fetch_version(url, version_field, left).await;
        }
    } else if version_from_main {
        // A redirect to another origin must not get its body published as our version.
        if same_origin(resp.url().as_str(), &m.target) && !is_html(&resp) {
            result.version = extract_version(&main_body, version_field);
        }
    }
    result
}

fn same_origin(a: &str, b: &str) -> bool {
    match (url::Url::parse(a), url::Url::parse(b)) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => false,
    }
}

fn is_html(resp: &reqwest::Response) -> bool {
    resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.to_ascii_lowercase().contains("html"))
}

/// Client for the version endpoint: it never follows redirects, so a hostile or misconfigured endpoint can't
/// bounce us to an internal URL whose first line then appears on the public dashboard.
fn version_client() -> &'static reqwest::Client {
    static C: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder().user_agent("uptimer/0.1").redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default()
    })
}

const MAX_BODY: usize = 1 << 20;
const MAX_VERSION_BODY: usize = 64 << 10;
const MAX_VERSION_LEN: usize = 64;

/// Read at most `limit` bytes (a misbehaving endpoint must not be able to exhaust memory), stopping early once
/// `stop_on` has been seen.
async fn read_body(resp: &mut reqwest::Response, limit: usize, stop_on: Option<&str>) -> Result<Vec<u8>, reqwest::Error> {
    let mut body = Vec::new();
    while let Some(c) = resp.chunk().await? {
        body.extend_from_slice(&c);
        if body.len() >= limit || stop_on.is_some_and(|kw| String::from_utf8_lossy(&body).contains(kw)) {
            break;
        }
    }
    Ok(body)
}

/// GET the version endpoint. Purely informational: any failure yields `None` and never affects the check.
async fn fetch_version(url: &str, field: Option<&str>, timeout: Duration) -> Option<String> {
    let mut resp = match version_client().get(url).timeout(timeout).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::debug!("version endpoint request failed: {}", e.without_url());
            return None;
        }
    };
    if !resp.status().is_success() {
        tracing::debug!("version endpoint answered {}", resp.status());
        return None;
    }
    if field.is_none() && is_html(&resp) {
        tracing::debug!("version endpoint returned HTML, not a version");
        return None;
    }
    let body = read_body(&mut resp, MAX_VERSION_BODY, None).await.ok()?;
    let v = extract_version(&body, field);
    if v.is_none() {
        tracing::debug!("no usable version found in the version endpoint response");
    }
    v
}

/// Pull a version string out of a response body: the JSON value at the dotted `field` path, or (no field) the
/// first line of the text. Values that aren't plainly version-like (see the allowlist below) are discarded.
fn extract_version(body: &[u8], field: Option<&str>) -> Option<String> {
    let raw = match field {
        Some(path) => {
            let mut v = serde_json::from_slice::<serde_json::Value>(body).ok()?;
            for part in path.split('.') {
                v = match v {
                    serde_json::Value::Object(mut o) => o.remove(part)?,
                    serde_json::Value::Array(mut a) => {
                        let i: usize = part.parse().ok()?;
                        if i >= a.len() {
                            return None;
                        }
                        a.swap_remove(i)
                    }
                    _ => return None,
                };
            }
            match v {
                serde_json::Value::String(s) => s,
                serde_json::Value::Number(n) => n.to_string(),
                _ => return None,
            }
        }
        None => String::from_utf8_lossy(body).lines().next().unwrap_or("").to_string(),
    };
    // Allowlist rather than strip: the value is remote-controlled, shown publicly and pasted into chat messages, so
    // anything that could be markup, a Slack/Discord mention (`<!channel>`), a bidi override or HTML is rejected.
    let v = raw.trim();
    let ok = !v.is_empty()
        && v.chars().count() <= MAX_VERSION_LEN
        && v.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '~' | ':' | '/' | '@' | '#' | '(' | ')' | '[' | ']' | ' '));
    ok.then(|| v.to_string())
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
        let err = reqwest::Client::new().get("example.com").send().await.unwrap_err();
        let msg = super::describe(err);
        assert!(msg.contains("relative URL without a base"), "got: {msg}");
    }
}

#[cfg(test)]
mod version_tests {
    use super::extract_version;
    use crate::{checkers, db::Monitor};
    use axum::{Router, http::StatusCode, routing::get};

    #[test]
    fn extracts_json_paths_and_plain_text() {
        let j = br#"{"version":"1.4.2","build":{"version":7,"tags":["a","b"]},"obj":{},"empty":""}"#;
        assert_eq!(extract_version(j, Some("version")).as_deref(), Some("1.4.2"));
        assert_eq!(extract_version(j, Some("build.version")).as_deref(), Some("7"));
        assert_eq!(extract_version(j, Some("build.tags.1")).as_deref(), Some("b"));
        for bad in ["missing", "obj", "empty", "build.tags.9", "version.deeper"] {
            assert_eq!(extract_version(j, Some(bad)), None, "{bad}");
        }
        assert_eq!(extract_version(b"not json", Some("version")), None);
        assert_eq!(extract_version(b"  v2.0.1 \nignored", None).as_deref(), Some("v2.0.1"));
        assert_eq!(extract_version(b"  \n", None), None);
    }

    #[test]
    fn version_must_look_like_a_version() {
        let long = format!(r#"{{"v":"{}"}}"#, "x".repeat(500));
        assert_eq!(extract_version(long.as_bytes(), Some("v")), None, "too long");
        for bad in ["<!channel>", "<!doctype html>", "a&b", "1.0\u{202e}", "v1\u{1b}[31m", "`x`", "@everyone!"] {
            let j = serde_json::json!({"v": bad}).to_string();
            assert_eq!(extract_version(j.as_bytes(), Some("v")), None, "{bad:?}");
        }
        for good in ["1.4.2", "v2.0.0-rc.1+build.5", "2024-06-01 (abc123)", "release/42", "1.0.0~beta"] {
            let j = serde_json::json!({"v": good}).to_string();
            assert_eq!(extract_version(j.as_bytes(), Some("v")).as_deref(), Some(good));
        }
    }

    async fn serve() -> String {
        let app = Router::new()
            .route("/", get(|| async { r#"{"app":"up","version":"3.1.0"}"# }))
            .route("/v", get(|| async { r#"{"version":"9.9.9"}"# }))
            .route("/broken", get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "oops") }))
            .route("/html", get(|| async { ([("content-type", "text/html")], "release") }))
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    "1.0"
                }),
            )
            .route("/hop", get(|| async { (StatusCode::FOUND, [("location", "/v")]) }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        base
    }

    fn mon(target: String, config: serde_json::Value) -> Monitor {
        Monitor {
            id: 1,
            name: "x".into(),
            kind: "http".into(),
            target,
            interval_s: 60,
            timeout_s: 2,
            retries: 1,
            config,
            enabled: true,
            channels: None,
            public: false,
            slug: None,
            notify_version_change: false,
            public_errors: false,
        }
    }

    #[tokio::test]
    async fn version_comes_from_the_endpoint_or_the_main_response_and_never_fails_the_check() {
        let base = serve().await;
        let c = reqwest::Client::new();

        let r = checkers::run(&c, &mon(base.clone(), serde_json::json!({"version_url": format!("{base}/v"), "version_field": "version"})))
            .await;
        assert!(r.ok);
        assert_eq!(r.version.as_deref(), Some("9.9.9"));

        let r = checkers::run(&c, &mon(base.clone(), serde_json::json!({"version_field": "version", "keyword": "up"}))).await;
        assert!(r.ok);
        assert_eq!(r.version.as_deref(), Some("3.1.0"));

        // A broken version endpoint leaves the monitor up, just without a version.
        let r = checkers::run(&c, &mon(base.clone(), serde_json::json!({"version_url": format!("{base}/broken")}))).await;
        assert!(r.ok && r.version.is_none(), "{r:?}");

        // No redirects, and no HTML pages posing as a version.
        let r =
            checkers::run(&c, &mon(base.clone(), serde_json::json!({"version_url": format!("{base}/hop"), "version_field": "version"})))
                .await;
        assert!(r.ok && r.version.is_none(), "{r:?}");
        let r = checkers::run(&c, &mon(base.clone(), serde_json::json!({"version_url": format!("{base}/html")}))).await;
        assert!(r.ok && r.version.is_none(), "{r:?}");

        // Not configured: no version, no extra work.
        let r = checkers::run(&c, &mon(base, serde_json::json!({}))).await;
        assert!(r.ok && r.version.is_none());
    }

    #[tokio::test]
    async fn down_checks_carry_no_version() {
        let r = checkers::run(&reqwest::Client::new(), &mon("http://127.0.0.1:1".into(), serde_json::json!({"version_field": "v"}))).await;
        assert!(!r.ok && r.version.is_none());
    }

    #[tokio::test]
    async fn a_hung_version_endpoint_neither_fails_nor_outlasts_the_check() {
        let base = serve().await;
        let mut m = mon(base.clone(), serde_json::json!({"version_url": format!("{base}/slow")}));
        m.timeout_s = 2;
        let t = std::time::Instant::now();
        let r = checkers::run(&reqwest::Client::new(), &m).await;
        assert!(r.ok && r.version.is_none(), "{r:?}");
        assert!(t.elapsed() < std::time::Duration::from_millis(2500), "took {:?}", t.elapsed());
    }

    #[tokio::test]
    async fn keyword_is_not_echoed_in_the_error() {
        let base = serve().await;
        let r = checkers::run(&reqwest::Client::new(), &mon(base, serde_json::json!({"keyword": "KW-SECRET"}))).await;
        assert!(!r.ok && !r.error.as_deref().unwrap().contains("KW-SECRET"), "{r:?}");
    }
}

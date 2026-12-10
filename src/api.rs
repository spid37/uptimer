//! Read-only HTTP API and dashboard. All configuration lives in the JSON files; nothing here writes.

use crate::{
    db::{self, Channel, CheckRow, Monitor},
    state::AppState,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{Query, State},
    http::{HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

type S = State<Arc<AppState>>;
type ApiResult<T> = Result<T, ApiError>;

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}
impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        tracing::error!("database error: {e}");
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "database error".into())
    }
}
fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "not found".into())
}

pub fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/summary", get(summary))
        .route("/incidents", get(incidents))
        .route("/version-changes", get(version_changes))
        .route("/channels", get(list_channels))
        .fallback(|| async { not_found() });

    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/badge/{slug}/{file}", get(crate::badge::badge))
        .nest("/api", api)
        .fallback(static_file)
        .layer(axum::middleware::map_response(security_headers))
        .with_state(state)
}

/// Defence in depth for the public dashboard. The page uses inline script/style, so CSP allows 'unsafe-inline'
/// but still blocks third-party loads, framing, and form posts.
async fn security_headers(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data:; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    );
    resp
}

/// The API is public, so a monitor URL is reduced to its origin (`scheme://host[:port]`): credentials, path,
/// query and fragment can all carry secrets (`/hook/<token>`, `?key=...`). Non-URL targets (`host:port`) are shown as is.
fn redact_target(target: &str) -> String {
    match url::Url::parse(target) {
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => u.origin().ascii_serialization(),
        _ => target.to_string(),
    }
}

/// What the public API says about a monitor: exactly what the dashboard card shows, nothing more. An explicit
/// allowlist: the internal `Monitor` record (config, alert channel routing, retries, slug, ...) is never
/// serialised, so a new config field can't leak by default.
#[derive(Serialize)]
struct PublicMonitor {
    name: String,
    kind: String,
    target: String,
    interval_s: i64,
}

fn public(m: Monitor) -> PublicMonitor {
    PublicMonitor { name: m.name, kind: m.kind, target: redact_target(&m.target), interval_s: m.interval_s }
}

/// Single definition of a monitor's state, shared by the dashboard API and the public badges.
pub fn monitor_state(enabled: bool, open_incident: bool, has_checks: bool) -> &'static str {
    if !enabled {
        "paused"
    } else if open_incident {
        "down"
    } else if !has_checks {
        "pending"
    } else {
        "up"
    }
}

#[derive(Serialize)]
struct OpenIncident {
    started_at: i64,
}

#[derive(Serialize)]
struct MonitorStatus {
    #[serde(flatten)]
    monitor: PublicMonitor,
    status: &'static str,
    last_checked: Option<i64>,
    last_latency_ms: Option<i64>,
    last_error: Option<String>,
    uptime_24h: Option<f64>,
    uptime_7d: Option<f64>,
    uptime_30d: Option<f64>,
    /// Only when the monitor is down: when the outage began.
    open_incident: Option<OpenIncident>,
    recent: Vec<CheckRow>,
    /// Latest version reported by the service, and when it was first seen (version tracking only).
    version: Option<String>,
    version_since: Option<i64>,
}

async fn summary(State(st): S) -> ApiResult<Json<Vec<MonitorStatus>>> {
    let now = db::now();
    let mut out = Vec::new();
    for m in db::list_monitors(&st.pool).await? {
        let recent = db::recent_checks(&st.pool, m.id, 60).await?;
        let open_incident = db::open_incident(&st.pool, m.id).await?;
        let last = recent.last().cloned();
        let status = monitor_state(m.enabled, open_incident.is_some(), last.is_some());
        // Only while the config still tracks a version: removing it from monitors.json removes it from the card.
        let shown = |e: String| if m.public_errors { e } else { crate::checkers::public_category(&e) };
        let recent: Vec<CheckRow> = recent
            .into_iter()
            .map(|mut c| {
                c.error = c.error.take().map(&shown);
                c
            })
            .collect();
        let last = recent.last().cloned();
        let tracks = m.config.get("version_url").is_some() || m.config.get("version_field").is_some();
        let (version, version_since) = match tracks.then(|| db::latest_version(&st.pool, m.id)) {
            Some(q) => match q.await? {
                Some((v, at)) => (Some(v), Some(at)),
                None => (None, None),
            },
            None => (None, None),
        };
        out.push(MonitorStatus {
            version,
            version_since,
            status,
            last_checked: last.as_ref().map(|c| c.ts),
            last_latency_ms: last.as_ref().and_then(|c| c.latency_ms),
            last_error: last.as_ref().and_then(|c| c.error.clone()),
            uptime_24h: db::uptime(&st.pool, m.id, now - 86_400).await?,
            uptime_7d: db::uptime(&st.pool, m.id, now - 7 * 86_400).await?,
            uptime_30d: db::uptime(&st.pool, m.id, now - 30 * 86_400).await?,
            open_incident: open_incident.map(|i| OpenIncident { started_at: i.started_at }),
            recent,
            monitor: public(m),
        });
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<i64>,
}

async fn incidents(State(st): S, Query(q): Query<LimitQuery>) -> ApiResult<Json<Vec<db::IncidentView>>> {
    let mut list = db::list_incidents(&st.pool, q.limit.unwrap_or(50).clamp(1, 500)).await?;
    for i in &mut list {
        if !i.public_errors {
            i.reason = i.reason.take().map(|r| crate::checkers::public_category(&r));
        }
    }
    Ok(Json(list))
}

async fn version_changes(State(st): S, Query(q): Query<LimitQuery>) -> ApiResult<Json<Vec<db::VersionChange>>> {
    Ok(Json(db::list_version_changes(&st.pool, q.limit.unwrap_or(20).clamp(1, 200)).await?))
}

/// Names and kinds only: `Channel` never serializes its target (webhook URL / address).
async fn list_channels(State(st): S) -> ApiResult<Json<Vec<Channel>>> {
    Ok(Json(db::list_channels(&st.pool).await?))
}

// ---------- dashboard ----------

#[derive(RustEmbed)]
#[folder = "web/"]
struct Assets;

async fn static_file(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    // Only extension-less paths fall back to the dashboard. A missing /assets/x.svg must be a 404: a cached
    // HTML body served as an image (or font) is broken for as long as a CDN keeps it.
    let is_file_like = path.rsplit('/').next().is_some_and(|f| f.contains('.'));
    if is_file_like && Assets::get(path).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    match Assets::get(path).or_else(|| Assets::get("index.html")) {
        Some(file) => {
            let mime = mime_guess::from_path(if Assets::get(path).is_some() { path } else { "index.html" }).first_or_octet_stream();
            let mut resp = Response::new(Body::from(file.data.into_owned()));
            resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(mime.as_ref()).unwrap());
            if path.starts_with("assets/") && Assets::get(path).is_some() {
                resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=86400"));
            }
            resp
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ChannelSpec, Config};
    use std::sync::Mutex;

    const SECRET: &str = "https://discord.com/api/webhooks/123/TOP-SECRET-TOKEN";

    async fn serve() -> String {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("uptimer-api-test-{}-{n}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = db::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        let cfg = Config {
            monitors: vec![],
            channels: vec![ChannelSpec { name: "ops".into(), kind: "discord".into(), target: SECRET.into(), enabled: true }],
            smtp: None,
        };
        db::sync_config(&pool, &cfg).await.unwrap();
        let st = Arc::new(AppState {
            pool,
            http: reqwest::Client::new(),
            smtp: None,
            retention_days: 90,
            tasks: Mutex::new(Default::default()),
            badge_cache: Default::default(),
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, router(st)).await.unwrap() });
        base
    }

    #[tokio::test]
    async fn api_is_read_only_and_never_exposes_channel_targets() {
        let base = serve().await;
        let c = reqwest::Client::new();
        let code = |r: reqwest::Response| r.status().as_u16();

        for path in ["/healthz", "/api/summary", "/api/incidents", "/api/channels", "/api/version-changes"] {
            assert_eq!(code(c.get(format!("{base}{path}")).send().await.unwrap()), 200, "{path}");
        }

        let body = c.get(format!("{base}/api/channels")).send().await.unwrap().text().await.unwrap();
        assert!(body.contains("ops") && body.contains("discord"), "{body}");
        assert!(!body.contains("TOP-SECRET") && !body.contains("webhooks") && !body.contains("target"), "{body}");

        // No write routes exist.
        let json = serde_json::json!({"name":"x"});
        assert_eq!(code(c.post(format!("{base}/api/summary")).json(&json).send().await.unwrap()), 405);
        assert_eq!(code(c.post(format!("{base}/api/channels")).json(&json).send().await.unwrap()), 405);
        assert_eq!(code(c.put(format!("{base}/api/summary")).json(&json).send().await.unwrap()), 405);
        assert_eq!(code(c.delete(format!("{base}/api/summary")).send().await.unwrap()), 405);
        // Routes the dashboard doesn't use are not served at all.
        for gone in ["/api/monitors", "/api/monitors/1", "/api/monitors/1/checks"] {
            assert_eq!(code(c.get(format!("{base}{gone}")).send().await.unwrap()), 404, "{gone}");
        }
        assert_eq!(code(c.delete(format!("{base}/api/channels/1")).send().await.unwrap()), 404);
        assert_eq!(code(c.get(format!("{base}/api/nope")).send().await.unwrap()), 404);
    }

    #[test]
    fn redacts_credentials_and_query_from_public_targets() {
        assert_eq!(redact_target("https://user:pw@host.example:8443/hook/SECRET?token=abc#x"), "https://host.example:8443");
        assert_eq!(redact_target("https://example.com/health"), "https://example.com");
        assert_eq!(redact_target("https://example.com"), "https://example.com");
        assert_eq!(redact_target("db.internal:5432"), "db.internal:5432");
        assert_eq!(redact_target("192.168.1.10"), "192.168.1.10");
    }

    #[tokio::test]
    async fn serves_dashboard_assets_and_falls_back_to_index() {
        let base = serve().await;
        let c = reqwest::Client::new();
        let r = c.get(format!("{base}/assets/wordmark.svg")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(r.headers()["content-type"], "image/svg+xml");
        assert!(r.headers()["cache-control"].to_str().unwrap().contains("max-age"));
        let r = c.get(format!("{base}/assets/fonts/inter-400.woff2")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let r = c.get(format!("{base}/assets/nope.svg")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404, "missing asset must not return the HTML page");
        let r = c.get(format!("{base}/some/unknown/page")).send().await.unwrap();
        assert!(r.headers().get("cache-control").is_none());
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
        assert!(r.headers()["content-security-policy"].to_str().unwrap().contains("frame-ancestors 'none'"));
        assert!(r.text().await.unwrap().contains("uptimer"));
    }

    #[tokio::test]
    async fn badges_only_for_public_monitors_and_never_leak() {
        let base = serve_with_monitors().await;
        let c = reqwest::Client::new();

        let r = c.get(format!("{base}/badge/pub/status.svg")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(r.headers()["content-type"], "image/svg+xml");
        let cc = r.headers()["cache-control"].to_str().unwrap().to_string();
        assert!(cc.contains("max-age=60") && cc.contains("s-maxage=60"), "{cc}");
        assert_eq!(r.headers()["cross-origin-resource-policy"], "cross-origin");
        let body = r.text().await.unwrap();
        assert!(body.contains("pending") && body.contains("Public Site"), "{body}");
        assert!(!body.contains("secret.internal") && !body.contains("10.0.0.5"), "{body}");

        let r = c.get(format!("{base}/badge/pub/uptime.svg?window=7d")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert!(r.text().await.unwrap().contains("uptime 7d"));

        // Private monitor and nonexistent slug are byte-identical 404s.
        let private = c.get(format!("{base}/badge/secret-svc/status.svg")).send().await.unwrap();
        let missing = c.get(format!("{base}/badge/does-not-exist/status.svg")).send().await.unwrap();
        assert_eq!((private.status().as_u16(), missing.status().as_u16()), (404, 404));
        assert_eq!(private.headers()["cache-control"], missing.headers()["cache-control"]);
        let (pb, mb) = (private.text().await.unwrap(), missing.text().await.unwrap());
        assert_eq!(pb, mb);
        assert!(!pb.contains("Secret"), "{pb}");

        assert_eq!(c.get(format!("{base}/badge/pub/other.svg")).send().await.unwrap().status().as_u16(), 404);
        assert_eq!(c.get(format!("{base}/badge/pub/uptime.svg?window=1y")).send().await.unwrap().status().as_u16(), 400);
        assert!(c.get(format!("{base}/badge/pub/status.svg")).send().await.unwrap().headers().contains_key("x-content-type-options"));
    }

    #[tokio::test]
    async fn errors_are_categories_unless_the_monitor_opts_in() {
        let (base, pool) = serve_with_pool().await;
        let c = reqwest::Client::new();
        let id = db::list_monitors(&pool).await.unwrap().iter().find(|m| m.name == "Public Site").unwrap().id;
        let detail = "connect failed: Connection refused (os error 111) 10.9.9.9:80";
        db::insert_check(&pool, id, false, None, Some(detail)).await.unwrap();
        db::start_incident(&pool, id, detail).await.unwrap();
        let get = |p: &str| {
            let (c, u) = (c.clone(), format!("{base}{p}"));
            async move { c.get(u).send().await.unwrap().text().await.unwrap() }
        };
        for p in ["/api/summary", "/api/incidents"] {
            let body = get(p).await;
            assert!(body.contains("Connection failed") && !body.contains("10.9.9.9") && !body.contains("os error"), "{p}: {body}");
        }
        sqlx::query("UPDATE monitors SET public_errors=1 WHERE id=?").bind(id).execute(&pool).await.unwrap();
        for p in ["/api/summary", "/api/incidents"] {
            assert!(get(p).await.contains("10.9.9.9:80"), "{p} opt-in");
        }
    }

    #[tokio::test]
    async fn removed_monitors_disappear_from_every_route() {
        let (base, pool) = serve_with_pool().await;
        let c = reqwest::Client::new();
        let id = db::list_monitors(&pool).await.unwrap().iter().find(|m| m.name == "Secret Svc").unwrap().id;
        db::insert_check(&pool, id, false, None, Some("boom")).await.unwrap();
        db::start_incident(&pool, id, "boom").await.unwrap();
        db::record_version(&pool, id, "9.9").await.unwrap();
        let get = |p: String| {
            let c = c.clone();
            async move { c.get(p).send().await.unwrap().text().await.unwrap() }
        };
        for path in ["/api/summary", "/api/incidents", "/api/version-changes"] {
            assert!(get(format!("{base}{path}")).await.contains("Secret Svc"), "{path} before");
        }

        // Drop it from the config: archived.
        let keep = crate::config::MonitorSpec {
            name: "Public Site".into(),
            kind: "tcp".into(),
            target: "10.0.0.5:80".into(),
            interval_s: 60,
            timeout_s: 10,
            retries: 2,
            enabled: true,
            channels: None,
            config: serde_json::json!({}),
            public: true,
            slug: Some("pub".into()),
            notify_version_change: false,
            public_errors: false,
        };
        db::sync_config(&pool, &Config { monitors: vec![keep], channels: vec![], smtp: None }).await.unwrap();
        for path in ["/api/incidents", "/api/version-changes", "/api/summary"] {
            let body = get(format!("{base}{path}")).await;
            assert!(!body.contains("Secret Svc") && !body.contains("boom"), "{path}: {body}");
        }
    }

    async fn serve_with_monitors() -> String {
        serve_with_pool().await.0
    }

    async fn serve_with_pool() -> (String, sqlx::SqlitePool) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1000);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("uptimer-badge-test-{}-{n}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = db::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        let mk = |name: &str, target: &str, public: bool, slug: Option<&str>| crate::config::MonitorSpec {
            name: name.into(),
            kind: "tcp".into(),
            target: target.into(),
            interval_s: 60,
            timeout_s: 10,
            retries: 2,
            enabled: true,
            channels: None,
            config: serde_json::json!({"version_field": "v"}),
            public,
            slug: slug.map(String::from),
            notify_version_change: false,
            public_errors: false,
        };
        let cfg = Config {
            monitors: vec![mk("Public Site", "10.0.0.5:80", true, Some("pub")), mk("Secret Svc", "secret.internal:5432", false, None)],
            channels: vec![],
            smtp: None,
        };
        db::sync_config(&pool, &cfg).await.unwrap();
        let st = Arc::new(AppState {
            pool: pool.clone(),
            http: reqwest::Client::new(),
            smtp: None,
            retention_days: 90,
            tasks: Mutex::new(Default::default()),
            badge_cache: Default::default(),
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, router(st)).await.unwrap() });
        (base, pool)
    }

    #[test]
    fn public_monitor_view_is_an_allowlist_with_no_config() {
        let m = Monitor {
            id: 1,
            name: "x".into(),
            kind: "http".into(),
            target: "https://u:p@x.example/hook/SECRET?t=1".into(),
            interval_s: 60,
            timeout_s: 10,
            retries: 2,
            enabled: true,
            channels: Some(vec!["ops-private".into()]),
            public: true,
            slug: Some("slug-secret".into()),
            notify_version_change: true,
            public_errors: false,
            config: serde_json::json!({"keyword": "KW-SECRET", "version_url": "https://x.example/v?token=TOK", "version_field": "v"}),
        };
        let out = serde_json::to_string(&public(m)).unwrap();
        for leaked in ["SECRET", "KW-", "TOK", "u:p", "ops-private", "config", "channels", "slug", "retries", "timeout"] {
            assert!(!out.contains(leaked), "{leaked} leaked: {out}");
        }
        assert_eq!(out, r#"{"name":"x","kind":"http","target":"https://x.example","interval_s":60}"#);
    }
}

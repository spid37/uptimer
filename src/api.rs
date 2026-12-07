//! Read-only HTTP API and dashboard. All configuration lives in the JSON files; nothing here writes.

use crate::{
    db::{self, Channel, CheckRow, Incident, Monitor},
    state::AppState,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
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
        .route("/monitors", get(list_monitors))
        .route("/monitors/{id}", get(get_monitor))
        .route("/monitors/{id}/checks", get(checks))
        .route("/incidents", get(incidents))
        .route("/channels", get(list_channels))
        .fallback(|| async { not_found() });

    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .nest("/api", api)
        .fallback(static_file)
        .with_state(state)
}

#[derive(Serialize)]
struct MonitorStatus {
    #[serde(flatten)]
    monitor: Monitor,
    status: &'static str,
    last_checked: Option<i64>,
    last_latency_ms: Option<i64>,
    last_error: Option<String>,
    uptime_24h: Option<f64>,
    uptime_7d: Option<f64>,
    uptime_30d: Option<f64>,
    open_incident: Option<Incident>,
    recent: Vec<CheckRow>,
}

async fn summary(State(st): S) -> ApiResult<Json<Vec<MonitorStatus>>> {
    let now = db::now();
    let mut out = Vec::new();
    for m in db::list_monitors(&st.pool).await? {
        let recent = db::recent_checks(&st.pool, m.id, 60).await?;
        let open_incident = db::open_incident(&st.pool, m.id).await?;
        let last = recent.last().cloned();
        let status = if !m.enabled {
            "paused"
        } else if open_incident.is_some() {
            "down"
        } else if last.is_none() {
            "pending"
        } else {
            "up"
        };
        out.push(MonitorStatus {
            status,
            last_checked: last.as_ref().map(|c| c.ts),
            last_latency_ms: last.as_ref().and_then(|c| c.latency_ms),
            last_error: last.as_ref().and_then(|c| c.error.clone()),
            uptime_24h: db::uptime(&st.pool, m.id, now - 86_400).await?,
            uptime_7d: db::uptime(&st.pool, m.id, now - 7 * 86_400).await?,
            uptime_30d: db::uptime(&st.pool, m.id, now - 30 * 86_400).await?,
            open_incident,
            recent,
            monitor: m,
        });
    }
    Ok(Json(out))
}

async fn list_monitors(State(st): S) -> ApiResult<Json<Vec<Monitor>>> {
    Ok(Json(db::list_monitors(&st.pool).await?))
}

async fn get_monitor(State(st): S, Path(id): Path<i64>) -> ApiResult<Json<Monitor>> {
    db::get_monitor(&st.pool, id).await?.map(Json).ok_or_else(not_found)
}

#[derive(Deserialize)]
struct RangeQuery {
    /// Window in seconds (default 24h, max 30d).
    range: Option<i64>,
}

async fn checks(State(st): S, Path(id): Path<i64>, Query(q): Query<RangeQuery>) -> ApiResult<Json<Vec<CheckRow>>> {
    let range = q.range.unwrap_or(86_400).clamp(60, 30 * 86_400);
    Ok(Json(db::checks_since(&st.pool, id, db::now() - range).await?))
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<i64>,
}

async fn incidents(State(st): S, Query(q): Query<LimitQuery>) -> ApiResult<Json<Vec<db::IncidentView>>> {
    Ok(Json(db::list_incidents(&st.pool, q.limit.unwrap_or(50).clamp(1, 500)).await?))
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
    match Assets::get(path).or_else(|| Assets::get("index.html")) {
        Some(file) => {
            let mime = mime_guess::from_path(if Assets::get(path).is_some() { path } else { "index.html" })
                .first_or_octet_stream();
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

        for path in ["/healthz", "/api/summary", "/api/monitors", "/api/incidents", "/api/channels"] {
            assert_eq!(code(c.get(format!("{base}{path}")).send().await.unwrap()), 200, "{path}");
        }

        let body = c.get(format!("{base}/api/channels")).send().await.unwrap().text().await.unwrap();
        assert!(body.contains("ops") && body.contains("discord"), "{body}");
        assert!(!body.contains("TOP-SECRET") && !body.contains("webhooks") && !body.contains("target"), "{body}");

        // No write routes exist.
        let json = serde_json::json!({"name":"x"});
        assert_eq!(code(c.post(format!("{base}/api/monitors")).json(&json).send().await.unwrap()), 405);
        assert_eq!(code(c.post(format!("{base}/api/channels")).json(&json).send().await.unwrap()), 405);
        assert_eq!(code(c.put(format!("{base}/api/monitors/1")).json(&json).send().await.unwrap()), 405);
        assert_eq!(code(c.delete(format!("{base}/api/monitors/1")).send().await.unwrap()), 405);
        assert_eq!(code(c.delete(format!("{base}/api/channels/1")).send().await.unwrap()), 404);
        assert_eq!(code(c.get(format!("{base}/api/nope")).send().await.unwrap()), 404);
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
        let r = c.get(format!("{base}/some/unknown/page")).send().await.unwrap();
        assert!(r.headers().get("cache-control").is_none());
        assert!(r.text().await.unwrap().contains("uptimer"));
    }
}

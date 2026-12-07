use crate::{
    db::{self, Channel, ChannelInput, CheckRow, Incident, Monitor, MonitorInput},
    notify, scheduler,
    state::AppState,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, Request, State},
    http::{HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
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
        match &e {
            sqlx::Error::Database(d) if d.is_unique_violation() => {
                ApiError(StatusCode::CONFLICT, "a monitor with that name already exists".into())
            }
            _ => {
                tracing::error!("database error: {e}");
                ApiError(StatusCode::INTERNAL_SERVER_ERROR, "database error".into())
            }
        }
    }
}
fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}
fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "not found".into())
}

pub fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/summary", get(summary))
        .route("/monitors", get(list_monitors).post(create_monitor))
        .route("/monitors/{id}", get(get_monitor).put(update_monitor).delete(delete_monitor))
        .route("/monitors/{id}/checks", get(checks))
        .route("/incidents", get(incidents))
        .route("/channels", get(list_channels).post(create_channel))
        .route("/channels/{id}", axum::routing::delete(delete_channel))
        .route("/channels/{id}/test", post(test_channel))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_token));

    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .nest("/api", api)
        .fallback(static_file)
        .with_state(state)
}

/// Reads are open, except channels (they hold webhook URLs and email addresses).
/// Writes and channel reads need `Authorization: Bearer <UPTIMER_TOKEN>` when a token is configured.
async fn require_token(State(st): S, req: Request, next: Next) -> Response {
    let is_read = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let sensitive = req.uri().path().trim_start_matches("/api").starts_with("/channels");
    if !is_read || sensitive {
        if let Some(expected) = &st.token {
            let given = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "));
            if given != Some(expected.as_str()) {
                return ApiError(StatusCode::UNAUTHORIZED, "invalid or missing token".into()).into_response();
            }
        }
    }
    next.run(req).await
}

// ---------- monitors ----------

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

async fn create_monitor(State(st): S, Json(input): Json<MonitorInput>) -> ApiResult<(StatusCode, Json<Monitor>)> {
    input.validate().map_err(bad)?;
    let id = db::insert_monitor(&st.pool, &input).await?;
    let m = db::get_monitor(&st.pool, id).await?.ok_or_else(not_found)?;
    scheduler::spawn(&st, m.clone());
    Ok((StatusCode::CREATED, Json(m)))
}

async fn update_monitor(
    State(st): S,
    Path(id): Path<i64>,
    Json(input): Json<MonitorInput>,
) -> ApiResult<Json<Monitor>> {
    input.validate().map_err(bad)?;
    if !db::update_monitor(&st.pool, id, &input).await? {
        return Err(not_found());
    }
    let m = db::get_monitor(&st.pool, id).await?.ok_or_else(not_found)?;
    scheduler::spawn(&st, m.clone());
    Ok(Json(m))
}

async fn delete_monitor(State(st): S, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    scheduler::stop(&st, id);
    if db::delete_monitor(&st.pool, id).await? { Ok(StatusCode::NO_CONTENT) } else { Err(not_found()) }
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

// ---------- channels ----------

async fn list_channels(State(st): S) -> ApiResult<Json<Vec<Channel>>> {
    Ok(Json(db::list_channels(&st.pool).await?))
}

async fn create_channel(State(st): S, Json(input): Json<ChannelInput>) -> ApiResult<(StatusCode, Json<Channel>)> {
    if !["discord", "slack", "email"].contains(&input.kind.as_str()) {
        return Err(bad("kind must be one of: discord, slack, email"));
    }
    if input.target.trim().is_empty() || input.name.trim().is_empty() {
        return Err(bad("name and target are required"));
    }
    let id = db::insert_channel(&st.pool, &input).await?;
    let c = db::get_channel(&st.pool, id).await?.ok_or_else(not_found)?;
    Ok((StatusCode::CREATED, Json(c)))
}

async fn delete_channel(State(st): S, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    if db::delete_channel(&st.pool, id).await? { Ok(StatusCode::NO_CONTENT) } else { Err(not_found()) }
}

async fn test_channel(State(st): S, Path(id): Path<i64>) -> ApiResult<Json<serde_json::Value>> {
    let c = db::get_channel(&st.pool, id).await?.ok_or_else(not_found)?;
    notify::send(&st, &c, "[TEST] Uptimer", "✅ Test notification from Uptimer")
        .await
        .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok(Json(serde_json::json!({ "sent": true })))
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
            resp
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    async fn serve(token: Option<&str>) -> String {
        let path = std::env::temp_dir().join(format!("uptimer-api-test-{}-{}.db", std::process::id(), token.is_some()));
        let _ = std::fs::remove_file(&path);
        let pool = db::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        let st = Arc::new(AppState {
            pool,
            http: reqwest::Client::new(),
            token: token.map(String::from),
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
    async fn channels_and_writes_require_token_but_monitor_reads_do_not() {
        let base = serve(Some("secret")).await;
        let c = reqwest::Client::new();
        let status = |r: reqwest::Response| r.status().as_u16();

        assert_eq!(status(c.get(format!("{base}/api/summary")).send().await.unwrap()), 200);
        assert_eq!(status(c.get(format!("{base}/api/incidents")).send().await.unwrap()), 200);
        assert_eq!(status(c.get(format!("{base}/healthz")).send().await.unwrap()), 200);

        assert_eq!(status(c.get(format!("{base}/api/channels")).send().await.unwrap()), 401);
        assert_eq!(status(c.get(format!("{base}/api/channels")).bearer_auth("wrong").send().await.unwrap()), 401);
        assert_eq!(status(c.get(format!("{base}/api/channels")).bearer_auth("secret").send().await.unwrap()), 200);

        let body = serde_json::json!({"name":"a","kind":"discord","target":"https://discord.test/x"});
        assert_eq!(status(c.post(format!("{base}/api/channels")).json(&body).send().await.unwrap()), 401);
        assert_eq!(status(c.post(format!("{base}/api/channels")).bearer_auth("secret").json(&body).send().await.unwrap()), 201);
        assert_eq!(status(c.delete(format!("{base}/api/monitors/1")).send().await.unwrap()), 401);
    }
}

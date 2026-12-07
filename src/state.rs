use crate::config::SmtpCfg;
use sqlx::SqlitePool;
use std::{collections::HashMap, sync::Mutex};
use tokio::task::JoinHandle;

pub struct AppState {
    pub pool: SqlitePool,
    pub http: reqwest::Client,
    pub smtp: Option<SmtpCfg>,
    pub retention_days: i64,
    pub tasks: Mutex<HashMap<i64, JoinHandle<()>>>,
    /// Rendered public badges, keyed "slug/kind/window", so embedding sites can't turn into repeated 30-day scans.
    pub badge_cache: Mutex<HashMap<String, (std::time::Instant, String)>>,
}

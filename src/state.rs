use sqlx::SqlitePool;
use std::{collections::HashMap, sync::Mutex};
use tokio::task::JoinHandle;

#[derive(Clone)]
pub struct Smtp {
    pub url: String,
    pub from: String,
}

pub struct AppState {
    pub pool: SqlitePool,
    pub http: reqwest::Client,
    pub token: Option<String>,
    pub smtp: Option<Smtp>,
    pub retention_days: i64,
    pub tasks: Mutex<HashMap<i64, JoinHandle<()>>>,
}

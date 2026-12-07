use serde::{Deserialize, Serialize};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::str::FromStr;

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub async fn connect(url: &str) -> anyhow::Result<SqlitePool> {
    let opts = SqliteConnectOptions::from_str(url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new().max_connections(5).connect_with(opts).await?;
    sqlx::raw_sql(include_str!("../migrations/0001_init.sql")).execute(&pool).await?;
    Ok(pool)
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Monitor {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub target: String,
    pub interval_s: i64,
    pub timeout_s: i64,
    pub retries: i64,
    #[sqlx(json)]
    pub config: serde_json::Value,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MonitorInput {
    pub name: String,
    pub kind: String,
    pub target: String,
    pub interval_s: Option<i64>,
    pub timeout_s: Option<i64>,
    pub retries: Option<i64>,
    pub config: Option<serde_json::Value>,
    pub enabled: Option<bool>,
}

impl MonitorInput {
    pub fn validate(&self) -> Result<(), String> {
        if !["http", "tcp", "icmp", "grpc"].contains(&self.kind.as_str()) {
            return Err("kind must be one of: http, tcp, icmp, grpc".into());
        }
        if self.name.trim().is_empty() || self.target.trim().is_empty() {
            return Err("name and target are required".into());
        }
        let t = self.target.trim();
        if self.kind == "http" && !(t.starts_with("http://") || t.starts_with("https://")) {
            return Err(format!("HTTP targets must start with http:// or https:// (e.g. https://{t})"));
        }
        if self.interval_s.is_some_and(|i| i < 5) {
            return Err("interval_s must be >= 5".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Incident {
    pub id: i64,
    pub monitor_id: i64,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct IncidentView {
    pub id: i64,
    pub monitor_id: i64,
    pub monitor_name: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Channel {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub target: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChannelInput {
    pub name: String,
    pub kind: String,
    pub target: String,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CheckRow {
    pub ts: i64,
    pub ok: bool,
    pub latency_ms: Option<i64>,
    pub error: Option<String>,
}

pub async fn list_monitors(pool: &SqlitePool) -> sqlx::Result<Vec<Monitor>> {
    sqlx::query_as("SELECT id,name,kind,target,interval_s,timeout_s,retries,config,enabled FROM monitors ORDER BY name")
        .fetch_all(pool)
        .await
}

pub async fn get_monitor(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<Monitor>> {
    sqlx::query_as("SELECT id,name,kind,target,interval_s,timeout_s,retries,config,enabled FROM monitors WHERE id=?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

fn clamp(i: &MonitorInput) -> (i64, i64, i64) {
    let interval = i.interval_s.unwrap_or(60).max(5);
    let timeout = i.timeout_s.unwrap_or(10).clamp(1, interval);
    let retries = i.retries.unwrap_or(2).max(1);
    (interval, timeout, retries)
}

pub async fn insert_monitor(pool: &SqlitePool, i: &MonitorInput) -> sqlx::Result<i64> {
    let (interval, timeout, retries) = clamp(i);
    let cfg = i.config.clone().unwrap_or_else(|| serde_json::json!({}));
    let r = sqlx::query(
        "INSERT INTO monitors(name,kind,target,interval_s,timeout_s,retries,config,enabled,created_at) VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(i.name.trim())
    .bind(&i.kind)
    .bind(i.target.trim())
    .bind(interval)
    .bind(timeout)
    .bind(retries)
    .bind(sqlx::types::Json(cfg))
    .bind(i.enabled.unwrap_or(true))
    .bind(now())
    .execute(pool)
    .await?;
    Ok(r.last_insert_rowid())
}

pub async fn update_monitor(pool: &SqlitePool, id: i64, i: &MonitorInput) -> sqlx::Result<bool> {
    let (interval, timeout, retries) = clamp(i);
    let cfg = i.config.clone().unwrap_or_else(|| serde_json::json!({}));
    let r = sqlx::query(
        "UPDATE monitors SET name=?,kind=?,target=?,interval_s=?,timeout_s=?,retries=?,config=?,enabled=? WHERE id=?",
    )
    .bind(i.name.trim())
    .bind(&i.kind)
    .bind(i.target.trim())
    .bind(interval)
    .bind(timeout)
    .bind(retries)
    .bind(sqlx::types::Json(cfg))
    .bind(i.enabled.unwrap_or(true))
    .bind(id)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn delete_monitor(pool: &SqlitePool, id: i64) -> sqlx::Result<bool> {
    let r = sqlx::query("DELETE FROM monitors WHERE id=?").bind(id).execute(pool).await?;
    Ok(r.rows_affected() > 0)
}

pub async fn insert_check(
    pool: &SqlitePool,
    monitor_id: i64,
    ok: bool,
    latency_ms: Option<i64>,
    error: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO checks(monitor_id,ts,ok,latency_ms,error) VALUES(?,?,?,?,?)")
        .bind(monitor_id)
        .bind(now())
        .bind(ok)
        .bind(latency_ms)
        .bind(error)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn recent_checks(pool: &SqlitePool, monitor_id: i64, limit: i64) -> sqlx::Result<Vec<CheckRow>> {
    let mut rows: Vec<CheckRow> = sqlx::query_as(
        "SELECT ts,ok,latency_ms,error FROM checks WHERE monitor_id=? ORDER BY ts DESC, id DESC LIMIT ?",
    )
    .bind(monitor_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.reverse();
    Ok(rows)
}

pub async fn checks_since(pool: &SqlitePool, monitor_id: i64, since: i64) -> sqlx::Result<Vec<CheckRow>> {
    sqlx::query_as("SELECT ts,ok,latency_ms,error FROM checks WHERE monitor_id=? AND ts>=? ORDER BY ts LIMIT 5000")
        .bind(monitor_id)
        .bind(since)
        .fetch_all(pool)
        .await
}

/// Uptime percentage over the window, or None when there are no checks yet.
pub async fn uptime(pool: &SqlitePool, monitor_id: i64, since: i64) -> sqlx::Result<Option<f64>> {
    sqlx::query_scalar("SELECT AVG(ok)*100.0 FROM checks WHERE monitor_id=? AND ts>=?")
        .bind(monitor_id)
        .bind(since)
        .fetch_one(pool)
        .await
}

pub async fn open_incident(pool: &SqlitePool, monitor_id: i64) -> sqlx::Result<Option<Incident>> {
    sqlx::query_as(
        "SELECT id,monitor_id,started_at,ended_at,reason FROM incidents WHERE monitor_id=? AND ended_at IS NULL ORDER BY id DESC LIMIT 1",
    )
    .bind(monitor_id)
    .fetch_optional(pool)
    .await
}

pub async fn start_incident(pool: &SqlitePool, monitor_id: i64, reason: &str) -> sqlx::Result<i64> {
    let r = sqlx::query("INSERT INTO incidents(monitor_id,started_at,reason) VALUES(?,?,?)")
        .bind(monitor_id)
        .bind(now())
        .bind(reason)
        .execute(pool)
        .await?;
    Ok(r.last_insert_rowid())
}

/// Closes the incident and returns its start time.
pub async fn end_incident(pool: &SqlitePool, id: i64) -> sqlx::Result<i64> {
    sqlx::query("UPDATE incidents SET ended_at=? WHERE id=?").bind(now()).bind(id).execute(pool).await?;
    sqlx::query_scalar("SELECT started_at FROM incidents WHERE id=?").bind(id).fetch_one(pool).await
}

pub async fn list_incidents(pool: &SqlitePool, limit: i64) -> sqlx::Result<Vec<IncidentView>> {
    sqlx::query_as(
        "SELECT i.id,i.monitor_id,m.name AS monitor_name,i.started_at,i.ended_at,i.reason \
         FROM incidents i JOIN monitors m ON m.id=i.monitor_id ORDER BY i.started_at DESC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn list_channels(pool: &SqlitePool) -> sqlx::Result<Vec<Channel>> {
    sqlx::query_as("SELECT id,name,kind,target,enabled FROM channels ORDER BY id").fetch_all(pool).await
}

pub async fn get_channel(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<Channel>> {
    sqlx::query_as("SELECT id,name,kind,target,enabled FROM channels WHERE id=?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn insert_channel(pool: &SqlitePool, c: &ChannelInput) -> sqlx::Result<i64> {
    let r = sqlx::query("INSERT INTO channels(name,kind,target,enabled) VALUES(?,?,?,?)")
        .bind(&c.name)
        .bind(&c.kind)
        .bind(&c.target)
        .bind(c.enabled.unwrap_or(true))
        .execute(pool)
        .await?;
    Ok(r.last_insert_rowid())
}

pub async fn delete_channel(pool: &SqlitePool, id: i64) -> sqlx::Result<bool> {
    let r = sqlx::query("DELETE FROM channels WHERE id=?").bind(id).execute(pool).await?;
    Ok(r.rows_affected() > 0)
}

pub async fn prune_checks(pool: &SqlitePool, older_than: i64) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM checks WHERE ts<?").bind(older_than).execute(pool).await?.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::MonitorInput;

    fn input(kind: &str, target: &str) -> MonitorInput {
        MonitorInput {
            name: "x".into(), kind: kind.into(), target: target.into(),
            interval_s: None, timeout_s: None, retries: None, config: None, enabled: None,
        }
    }

    #[test]
    fn http_target_needs_scheme() {
        let err = input("http", "s3r.dev").validate().unwrap_err();
        assert!(err.contains("https://s3r.dev"));
        assert!(input("http", "https://s3r.dev").validate().is_ok());
        assert!(input("tcp", "s3r.dev:443").validate().is_ok());
        assert!(input("icmp", "s3r.dev").validate().is_ok());
    }
}

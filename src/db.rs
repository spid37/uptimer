use crate::config::Config;
use serde::Serialize;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::str::FromStr;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub async fn connect(url: &str) -> anyhow::Result<SqlitePool> {
    let opts = SqliteConnectOptions::from_str(url)?.create_if_missing(true).journal_mode(SqliteJournalMode::Wal).foreign_keys(true);
    let pool = SqlitePoolOptions::new().max_connections(5).connect_with(opts).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

/// Internal record. Deliberately not `Serialize`: the public API uses `api::PublicMonitor` instead.
#[derive(Debug, Clone, sqlx::FromRow)]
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
    /// Channel names this monitor alerts; `None` means all enabled channels.
    #[sqlx(json(nullable))]
    pub channels: Option<Vec<String>>,
    /// Badges may show this monitor (opt-in). Badge lookups filter in SQL; kept on the record for completeness.
    #[allow(dead_code)]
    pub public: bool,
    #[allow(dead_code)]
    pub slug: Option<String>,
    /// Alert channels when the tracked version changes.
    pub notify_version_change: bool,
    /// Show full error text on the public dashboard (default: category only).
    pub public_errors: bool,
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
    /// Not serialised: tells the API whether the reason may be shown in full.
    #[serde(skip_serializing)]
    pub public_errors: bool,
    pub monitor_name: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub reason: Option<String>,
}

/// One recorded version change, shown on the dashboard.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct VersionChange {
    pub monitor_name: String,
    /// The version before this change; `None` for the first version ever seen.
    pub from_version: Option<String>,
    pub version: String,
    pub seen_at: i64,
}

/// A notification channel. The target holds secrets (webhook URL, address), so it can never be serialized.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Channel {
    pub name: String,
    pub kind: String,
    #[serde(skip_serializing)]
    pub target: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CheckRow {
    pub ts: i64,
    pub ok: bool,
    pub latency_ms: Option<i64>,
    pub error: Option<String>,
}

const MONITOR_COLS: &str =
    "id,name,kind,target,interval_s,timeout_s,retries,config,enabled,channels,public,slug,notify_version_change,public_errors";

#[derive(Debug, Default, PartialEq)]
pub struct SyncReport {
    pub added: usize,
    pub updated: usize,
    pub archived: usize,
}

/// Make the database match the config files. Monitors are matched by name; ones no longer in the
/// files are archived (history kept, open incidents closed); channels are replaced wholesale.
pub async fn sync_config(pool: &SqlitePool, cfg: &Config) -> sqlx::Result<SyncReport> {
    let mut tx = pool.begin().await?;
    let mut report = SyncReport::default();
    let existing: Vec<(i64, String, bool)> = sqlx::query_as("SELECT id,name,archived FROM monitors").fetch_all(&mut *tx).await?;
    let ts = now();
    // Slugs are fully rewritten from the config below; clearing first lets two monitors swap slugs without
    // tripping the unique index mid-transaction.
    sqlx::query("UPDATE monitors SET slug=NULL, public=0").execute(&mut *tx).await?;

    for m in &cfg.monitors {
        let channels = m.channels.as_ref().map(|c| sqlx::types::Json(c.clone()));
        let config = sqlx::types::Json(m.config.clone());
        if let Some((id, _, _)) = existing.iter().find(|(_, name, _)| *name == m.name) {
            sqlx::query(
                "UPDATE monitors SET kind=?,target=?,interval_s=?,timeout_s=?,retries=?,config=?,enabled=?,channels=?,public=?,slug=?,notify_version_change=?,public_errors=?,archived=0 WHERE id=?",
            )
            .bind(&m.kind)
            .bind(&m.target)
            .bind(m.interval_s)
            .bind(m.timeout_s)
            .bind(m.retries)
            .bind(config)
            .bind(m.enabled)
            .bind(channels)
            .bind(m.public)
            .bind(&m.slug)
            .bind(m.notify_version_change)
            .bind(m.public_errors)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            if !m.enabled {
                // A paused monitor is not "down": don't leave its incident open (and "Open" on the dashboard) forever.
                sqlx::query("UPDATE incidents SET ended_at=? WHERE monitor_id=? AND ended_at IS NULL")
                    .bind(ts)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
            report.updated += 1;
        } else {
            sqlx::query(
                "INSERT INTO monitors(name,kind,target,interval_s,timeout_s,retries,config,enabled,channels,public,slug,notify_version_change,public_errors,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            )
            .bind(&m.name)
            .bind(&m.kind)
            .bind(&m.target)
            .bind(m.interval_s)
            .bind(m.timeout_s)
            .bind(m.retries)
            .bind(config)
            .bind(m.enabled)
            .bind(channels)
            .bind(m.public)
            .bind(&m.slug)
            .bind(m.notify_version_change)
            .bind(m.public_errors)
            .bind(ts)
            .execute(&mut *tx)
            .await?;
            report.added += 1;
        }
    }

    for (id, name, archived) in &existing {
        if !archived && !cfg.monitors.iter().any(|m| &m.name == name) {
            sqlx::query("UPDATE monitors SET archived=1 WHERE id=?").bind(id).execute(&mut *tx).await?;
            sqlx::query("UPDATE incidents SET ended_at=? WHERE monitor_id=? AND ended_at IS NULL")
                .bind(ts)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            report.archived += 1;
        }
    }

    sqlx::query("DELETE FROM channels").execute(&mut *tx).await?;
    for c in &cfg.channels {
        sqlx::query("INSERT INTO channels(name,kind,target,enabled) VALUES(?,?,?,?)")
            .bind(&c.name)
            .bind(&c.kind)
            .bind(&c.target)
            .bind(c.enabled)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(report)
}

/// Active (non-archived) monitors.
pub async fn list_monitors(pool: &SqlitePool) -> sqlx::Result<Vec<Monitor>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {MONITOR_COLS} FROM monitors WHERE archived=0 ORDER BY name"))).fetch_all(pool).await
}

/// Only opt-in monitors: a private monitor is indistinguishable from a missing one.
pub async fn get_public_by_slug(pool: &SqlitePool, slug: &str) -> sqlx::Result<Option<Monitor>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {MONITOR_COLS} FROM monitors WHERE slug=? AND public=1 AND archived=0")))
        .bind(slug)
        .fetch_optional(pool)
        .await
}

#[cfg(test)]
pub async fn get_monitor(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<Monitor>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {MONITOR_COLS} FROM monitors WHERE id=? AND archived=0")))
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn insert_check(pool: &SqlitePool, monitor_id: i64, ok: bool, latency_ms: Option<i64>, error: Option<&str>) -> sqlx::Result<()> {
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
    let mut rows: Vec<CheckRow> =
        sqlx::query_as("SELECT ts,ok,latency_ms,error FROM checks WHERE monitor_id=? ORDER BY ts DESC, id DESC LIMIT ?")
            .bind(monitor_id)
            .bind(limit)
            .fetch_all(pool)
            .await?;
    rows.reverse();
    Ok(rows)
}

/// Uptime percentage over the window, or None when there are no checks yet.
pub async fn uptime(pool: &SqlitePool, monitor_id: i64, since: i64) -> sqlx::Result<Option<f64>> {
    sqlx::query_scalar("SELECT AVG(ok)*100.0 FROM checks WHERE monitor_id=? AND ts>=?").bind(monitor_id).bind(since).fetch_one(pool).await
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
        "SELECT m.public_errors,m.name AS monitor_name,i.started_at,i.ended_at,i.reason \
         FROM incidents i JOIN monitors m ON m.id=i.monitor_id WHERE m.archived=0 ORDER BY i.started_at DESC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn list_channels(pool: &SqlitePool) -> sqlx::Result<Vec<Channel>> {
    sqlx::query_as("SELECT name,kind,target,enabled FROM channels ORDER BY id").fetch_all(pool).await
}

/// The version a monitor last reported, and when it first reported it.
pub async fn latest_version(pool: &SqlitePool, monitor_id: i64) -> sqlx::Result<Option<(String, i64)>> {
    sqlx::query_as("SELECT version,seen_at FROM version_changes WHERE monitor_id=? ORDER BY id DESC LIMIT 1")
        .bind(monitor_id)
        .fetch_optional(pool)
        .await
}

/// Record `version` if it differs from the last one. Returns `Some(previous)` when it changed
/// (`previous` is `None` the first time a version is seen) and `None` when nothing changed.
pub async fn record_version(pool: &SqlitePool, monitor_id: i64, version: &str) -> sqlx::Result<Option<Option<String>>> {
    let prev = latest_version(pool, monitor_id).await?.map(|(v, _)| v);
    if prev.as_deref() == Some(version) {
        return Ok(None);
    }
    sqlx::query("INSERT INTO version_changes(monitor_id,version,seen_at) VALUES(?,?,?)")
        .bind(monitor_id)
        .bind(version)
        .bind(now())
        .execute(pool)
        .await?;
    Ok(Some(prev))
}

pub async fn list_version_changes(pool: &SqlitePool, limit: i64) -> sqlx::Result<Vec<VersionChange>> {
    sqlx::query_as(
        "SELECT m.name AS monitor_name, \
                (SELECT p.version FROM version_changes p WHERE p.monitor_id=v.monitor_id AND p.id<v.id ORDER BY p.id DESC LIMIT 1) AS from_version, \
                v.version,v.seen_at \
         FROM version_changes v JOIN monitors m ON m.id=v.monitor_id \
         WHERE m.archived=0 AND (json_extract(m.config,'$.version_url') IS NOT NULL OR json_extract(m.config,'$.version_field') IS NOT NULL) \
         ORDER BY v.id DESC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn prune_checks(pool: &SqlitePool, older_than: i64) -> sqlx::Result<u64> {
    // Old version history ages out too, but each monitor keeps its current version (and when it appeared).
    sqlx::query("DELETE FROM version_changes WHERE seen_at<? AND id NOT IN (SELECT MAX(id) FROM version_changes GROUP BY monitor_id)")
        .bind(older_than)
        .execute(pool)
        .await?;
    Ok(sqlx::query("DELETE FROM checks WHERE ts<?").bind(older_than).execute(pool).await?.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ChannelSpec, MonitorSpec};

    pub fn spec(name: &str, target: &str) -> MonitorSpec {
        MonitorSpec {
            name: name.into(),
            kind: "tcp".into(),
            target: target.into(),
            interval_s: 60,
            timeout_s: 10,
            retries: 2,
            enabled: true,
            channels: None,
            config: serde_json::json!({}),
            public: false,
            slug: None,
            notify_version_change: false,
            public_errors: false,
        }
    }

    async fn pool(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("uptimer-db-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        connect(&format!("sqlite://{}", path.display())).await.unwrap()
    }

    fn cfg(monitors: Vec<MonitorSpec>, channels: Vec<ChannelSpec>) -> Config {
        Config { monitors, channels, smtp: None }
    }

    fn chan(name: &str) -> ChannelSpec {
        ChannelSpec { name: name.into(), kind: "discord".into(), target: format!("https://h/{name}"), enabled: true }
    }

    #[tokio::test]
    async fn sync_adds_updates_archives_and_restores() {
        let p = pool("sync").await;

        let r = sync_config(&p, &cfg(vec![spec("a", "h:1"), spec("b", "h:2")], vec![chan("c1")])).await.unwrap();
        assert_eq!(r, SyncReport { added: 2, updated: 0, archived: 0 });
        let a_id = list_monitors(&p).await.unwrap().iter().find(|m| m.name == "a").unwrap().id;
        insert_check(&p, a_id, true, Some(5), None).await.unwrap();
        let b_id = list_monitors(&p).await.unwrap().iter().find(|m| m.name == "b").unwrap().id;
        start_incident(&p, b_id, "down").await.unwrap();

        // a is changed in place (same id, history kept); b is removed.
        let mut a2 = spec("a", "h:9");
        a2.channels = Some(vec!["c1".into()]);
        let r = sync_config(&p, &cfg(vec![a2], vec![chan("c2")])).await.unwrap();
        assert_eq!(r, SyncReport { added: 0, updated: 1, archived: 1 });
        let active = list_monitors(&p).await.unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!((active[0].id, active[0].target.as_str()), (a_id, "h:9"));
        assert_eq!(active[0].channels, Some(vec!["c1".to_string()]));
        assert_eq!(recent_checks(&p, a_id, 10).await.unwrap().len(), 1);
        // Archived monitor: hidden everywhere (history is kept in the DB for a later restore), incident closed.
        assert!(get_monitor(&p, b_id).await.unwrap().is_none());
        assert!(open_incident(&p, b_id).await.unwrap().is_none());
        assert!(list_incidents(&p, 10).await.unwrap().is_empty(), "archived monitors' incidents are not served");
        // Channels replaced.
        let names: Vec<_> = list_channels(&p).await.unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, vec!["c2"]);

        // b comes back: restored with its old id and history.
        let r = sync_config(&p, &cfg(vec![spec("a", "h:9"), spec("b", "h:2")], vec![])).await.unwrap();
        assert_eq!(r, SyncReport { added: 0, updated: 2, archived: 0 });
        assert_eq!(list_monitors(&p).await.unwrap().iter().find(|m| m.name == "b").unwrap().id, b_id);
        assert!(list_channels(&p).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn resync_is_idempotent_and_migration_reruns_cleanly() {
        let p = pool("idem").await;
        let c = cfg(vec![spec("a", "h:1")], vec![chan("c1")]);
        sync_config(&p, &c).await.unwrap();
        let r = sync_config(&p, &c).await.unwrap();
        assert_eq!(r, SyncReport { added: 0, updated: 1, archived: 0 });
        assert_eq!(list_monitors(&p).await.unwrap().len(), 1);
    }

    /// The live database predates migrations: old schema, existing rows, no _sqlx_migrations table.
    #[tokio::test]
    async fn upgrades_a_pre_migration_database_keeping_history() {
        let path = std::env::temp_dir().join(format!("uptimer-db-legacy-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}", path.display());
        {
            let opts = SqliteConnectOptions::from_str(&url).unwrap().create_if_missing(true);
            let legacy = SqlitePoolOptions::new().connect_with(opts).await.unwrap();
            sqlx::raw_sql(include_str!("../migrations/0001_init.sql")).execute(&legacy).await.unwrap();
            sqlx::raw_sql(
                "INSERT INTO monitors(name,kind,target,created_at) VALUES('site','http','example.com',1);
                 INSERT INTO checks(monitor_id,ts,ok,error) VALUES(1,100,0,'builder error');
                 INSERT INTO incidents(monitor_id,started_at,reason) VALUES(1,100,'builder error');
                 INSERT INTO channels(name,kind,target) VALUES('old','discord','https://old/hook');",
            )
            .execute(&legacy)
            .await
            .unwrap();
            legacy.close().await;
        }

        let p = connect(&url).await.unwrap();
        let mut fixed = spec("site", "x:1");
        fixed.kind = "http".into();
        fixed.target = "https://example.com".into();
        let r = sync_config(&p, &cfg(vec![fixed], vec![])).await.unwrap();
        assert_eq!(r, SyncReport { added: 0, updated: 1, archived: 0 });

        let m = list_monitors(&p).await.unwrap().remove(0);
        assert_eq!((m.id, m.target.as_str()), (1, "https://example.com"));
        assert_eq!(recent_checks(&p, 1, 10).await.unwrap().len(), 1, "history kept");
        assert_eq!(list_incidents(&p, 10).await.unwrap().len(), 1);
        assert!(list_channels(&p).await.unwrap().is_empty(), "old UI-created channels replaced by file");
        // Reconnecting must not re-run migrations or fail.
        p.close().await;
        connect(&url).await.unwrap();
    }

    #[test]
    fn channel_target_is_never_serialized() {
        let c = Channel { name: "n".into(), kind: "discord".into(), target: "https://secret".into(), enabled: true };
        let json = serde_json::to_string(&c).unwrap();
        assert!(!json.contains("secret") && !json.contains("target"), "{json}");
    }

    #[tokio::test]
    async fn disabling_a_monitor_closes_its_open_incident() {
        let pool = pool("disable").await;
        let mut cfg = cfg(vec![spec("a", "h:1")], vec![]);
        sync_config(&pool, &cfg).await.unwrap();
        let id = list_monitors(&pool).await.unwrap()[0].id;
        start_incident(&pool, id, "down").await.unwrap();
        cfg.monitors[0].enabled = false;
        sync_config(&pool, &cfg).await.unwrap();
        assert!(open_incident(&pool, id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn public_and_slug_sync_and_can_be_swapped_or_revoked() {
        let p = pool("badges").await;
        let mut a = spec("a", "h:1");
        let mut b = spec("b", "h:2");
        (a.public, a.slug) = (true, Some("one".into()));
        (b.public, b.slug) = (true, Some("two".into()));
        sync_config(&p, &cfg(vec![a.clone(), b.clone()], vec![])).await.unwrap();
        assert_eq!(get_public_by_slug(&p, "one").await.unwrap().unwrap().name, "a");

        // Swap slugs in one sync: must not trip the unique index.
        (a.slug, b.slug) = (Some("two".into()), Some("one".into()));
        sync_config(&p, &cfg(vec![a.clone(), b.clone()], vec![])).await.unwrap();
        assert_eq!(get_public_by_slug(&p, "one").await.unwrap().unwrap().name, "b");

        // Revoking public hides it, and an unknown slug looks identical.
        a.public = false;
        a.slug = None;
        sync_config(&p, &cfg(vec![a, b], vec![])).await.unwrap();
        assert!(get_public_by_slug(&p, "two").await.unwrap().is_none());
        assert!(get_public_by_slug(&p, "nope").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn versions_are_recorded_only_on_change_and_survive_pruning() {
        let p = pool("versions").await;
        sync_config(&p, &cfg(vec![spec("a", "h:1")], vec![])).await.unwrap();
        let id = list_monitors(&p).await.unwrap()[0].id;

        assert!(latest_version(&p, id).await.unwrap().is_none());
        assert_eq!(record_version(&p, id, "1.0").await.unwrap(), Some(None), "first sighting");
        assert_eq!(record_version(&p, id, "1.0").await.unwrap(), None, "unchanged");
        assert_eq!(record_version(&p, id, "1.1").await.unwrap(), Some(Some("1.0".into())));
        assert_eq!(latest_version(&p, id).await.unwrap().unwrap().0, "1.1");

        // Only monitors whose config still tracks a version are listed.
        assert!(list_version_changes(&p, 10).await.unwrap().is_empty());
        let mut tracked = spec("a", "h:1");
        tracked.config = serde_json::json!({"version_field": "v"});
        sync_config(&p, &cfg(vec![tracked.clone()], vec![])).await.unwrap();
        let list = list_version_changes(&p, 10).await.unwrap();
        assert_eq!((list[0].from_version.as_deref(), list[0].version.as_str()), (Some("1.0"), "1.1"));
        assert_eq!((list[1].from_version.as_deref(), list[1].version.as_str()), (None, "1.0"));

        // Archived: hidden.
        sync_config(&p, &cfg(vec![], vec![])).await.unwrap();
        assert!(list_version_changes(&p, 10).await.unwrap().is_empty());
        sync_config(&p, &cfg(vec![tracked], vec![])).await.unwrap();

        // Everything is "old", but the current version is kept so the dashboard still knows it.
        prune_checks(&p, now() + 10).await.unwrap();
        assert_eq!(list_version_changes(&p, 10).await.unwrap().len(), 1);
        assert_eq!(latest_version(&p, id).await.unwrap().unwrap().0, "1.1");
    }
}

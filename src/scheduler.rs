use crate::{
    checkers, db,
    db::Monitor,
    notify::{self, Event},
    state::AppState,
};
use std::{sync::Arc, time::Duration};
use tokio::time::{MissedTickBehavior, interval, sleep};

/// (Re)start the probe loop for one monitor, replacing any running loop.
pub fn spawn(state: &Arc<AppState>, m: Monitor) {
    stop(state, m.id);
    if !m.enabled {
        return;
    }
    let id = m.id;
    let handle = tokio::spawn(run_monitor(state.clone(), m));
    state.tasks.lock().unwrap().insert(id, handle);
}

fn stop(state: &AppState, id: i64) {
    if let Some(h) = state.tasks.lock().unwrap().remove(&id) {
        h.abort();
    }
}

pub async fn start_all(state: &Arc<AppState>) -> anyhow::Result<()> {
    for m in db::list_monitors(&state.pool).await? {
        spawn(state, m);
    }
    Ok(())
}

pub struct Tracker {
    pub open: Option<i64>,
    pub failures: i64,
    /// Last version seen, so an unchanged value costs no DB write and a missing one never counts as a change.
    pub version: Option<String>,
    /// A different version seen once. It must be seen on two checks in a row before it counts, so a rolling
    /// deploy or a load balancer with mixed versions can't flip-flop the history and spam alerts.
    pub candidate: Option<String>,
}

/// Apply one check result: store it, open/close incidents, and fire alerts.
pub async fn step(state: &AppState, m: &Monitor, t: &mut Tracker, r: checkers::CheckResult) {
    let threshold = m.retries.max(1);
    if let Err(e) = db::insert_check(&state.pool, m.id, r.ok, r.latency_ms, r.error.as_deref()).await {
        tracing::error!(monitor = %m.name, "failed to store check: {e}");
    }

    if r.ok {
        if let Some(v) = r.version.as_deref() {
            if t.version.as_deref() == Some(v) {
                t.candidate = None;
            } else if t.candidate.as_deref() != Some(v) {
                t.candidate = Some(v.to_string());
            } else {
                t.candidate = None;
                match db::record_version(&state.pool, m.id, v).await {
                    Ok(prev) => {
                        t.version = Some(v.to_string());
                        if let Some(prev) = prev {
                            tracing::info!(monitor = %m.name, "version is now {v}");
                            if let (Some(from), true) = (prev, m.notify_version_change) {
                                notify::dispatch(state, m, Event::VersionChanged { from, to: v.to_string() }).await;
                            }
                        }
                    }
                    Err(e) => tracing::error!(monitor = %m.name, "failed to store version: {e}"),
                }
            }
        }
        t.failures = 0;
        if let Some(incident_id) = t.open.take() {
            match db::end_incident(&state.pool, incident_id).await {
                Ok(started) => {
                    let secs = (db::now() - started).max(0);
                    tracing::info!(monitor = %m.name, "recovered after {secs}s");
                    notify::dispatch(state, m, Event::Recovered { downtime_secs: secs }).await;
                }
                Err(e) => tracing::error!(monitor = %m.name, "failed to close incident: {e}"),
            }
        }
    } else {
        t.failures += 1;
        let reason = r.error.unwrap_or_else(|| "check failed".into());
        tracing::warn!(monitor = %m.name, failures = t.failures, "check failed: {reason}");
        if t.open.is_none() && t.failures >= threshold {
            match db::start_incident(&state.pool, m.id, &reason).await {
                Ok(id) => {
                    t.open = Some(id);
                    notify::dispatch(state, m, Event::Down { reason }).await;
                }
                Err(e) => tracing::error!(monitor = %m.name, "failed to open incident: {e}"),
            }
        }
    }
}

async fn run_monitor(state: Arc<AppState>, m: Monitor) {
    let open = db::open_incident(&state.pool, m.id).await.ok().flatten().map(|i| i.id);
    let version = db::latest_version(&state.pool, m.id).await.ok().flatten().map(|(v, _)| v);
    let mut tracker = Tracker { failures: if open.is_some() { m.retries.max(1) } else { 0 }, open, version, candidate: None };

    // Spread start-up load so every monitor doesn't fire in the same instant.
    let jitter = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_millis() as u64 % 3000).unwrap_or(0);
    sleep(Duration::from_millis(jitter)).await;

    let mut tick = interval(Duration::from_secs(m.interval_s.max(5) as u64));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let r = checkers::run(&state.http, &m).await;
        step(&state, &m, &mut tracker, r).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkers::CheckResult;
    use crate::config::{ChannelSpec, Config, MonitorSpec};
    use axum::{Router, extract::State, routing::post};
    use std::sync::Mutex;

    type Hits = Arc<Mutex<Vec<String>>>;

    async fn test_state(name: &str) -> Arc<AppState> {
        let path = std::env::temp_dir().join(format!("uptimer-test-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = db::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        Arc::new(AppState {
            pool,
            http: reqwest::Client::new(),
            smtp: None,
            retention_days: 90,
            tasks: Mutex::new(Default::default()),
            badge_cache: Default::default(),
        })
    }

    /// Local webhook that records every body it receives.
    async fn mock_webhook() -> (String, Hits) {
        let hits: Hits = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/hook",
                post(|State(h): State<Hits>, body: String| async move {
                    h.lock().unwrap().push(body);
                }),
            )
            .with_state(hits.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (url, hits)
    }

    /// One monitor plus two webhook channels ("a" and "b"), loaded the same way the app does: via sync_config.
    async fn setup(name: &str, retries: i64, channels: Option<Vec<&str>>) -> (Arc<AppState>, Monitor, Hits, Hits) {
        let st = test_state(name).await;
        let (url_a, hits_a) = mock_webhook().await;
        let (url_b, hits_b) = mock_webhook().await;
        let chan = |n: &str, url: String| ChannelSpec { name: n.into(), kind: "discord".into(), target: url, enabled: true };
        let cfg = Config {
            monitors: vec![MonitorSpec {
                name: "svc".into(),
                kind: "tcp".into(),
                target: "127.0.0.1:1".into(),
                interval_s: 5,
                timeout_s: 1,
                retries,
                enabled: true,
                channels: channels.map(|c| c.into_iter().map(String::from).collect()),
                config: serde_json::json!({"version_field": "v"}),
                public: false,
                slug: None,
                notify_version_change: false,
                public_errors: false,
            }],
            channels: vec![chan("a", url_a), chan("b", url_b)],
            smtp: None,
        };
        db::sync_config(&st.pool, &cfg).await.unwrap();
        let m = db::list_monitors(&st.pool).await.unwrap().remove(0);
        (st, m, hits_a, hits_b)
    }

    fn ok() -> CheckResult {
        CheckResult { ok: true, latency_ms: Some(5), error: None, version: None }
    }

    #[tokio::test]
    async fn down_then_up_makes_one_incident_and_one_alert_each() {
        let (st, m, hits, _) = setup("flow", 2, None).await;
        let mut t = Tracker { open: None, failures: 0, version: None, candidate: None };

        step(&st, &m, &mut t, ok()).await;
        step(&st, &m, &mut t, CheckResult::down("boom")).await;
        assert!(hits.lock().unwrap().is_empty(), "one failure must not alert (retries=2)");
        assert!(db::open_incident(&st.pool, m.id).await.unwrap().is_none());

        step(&st, &m, &mut t, CheckResult::down("boom")).await;
        step(&st, &m, &mut t, CheckResult::down("boom")).await; // still down: no duplicate
        assert_eq!(hits.lock().unwrap().len(), 1);
        assert!(hits.lock().unwrap()[0].contains("DOWN"));
        assert!(db::open_incident(&st.pool, m.id).await.unwrap().is_some());

        step(&st, &m, &mut t, ok()).await;
        step(&st, &m, &mut t, ok()).await;
        {
            let h = hits.lock().unwrap();
            assert_eq!(h.len(), 2);
            assert!(h[1].contains("UP"));
        }

        let incs = db::list_incidents(&st.pool, 10).await.unwrap();
        assert_eq!(incs.len(), 1);
        assert!(incs[0].ended_at.is_some());
    }

    fn ok_v(v: &str) -> CheckResult {
        CheckResult { version: Some(v.into()), ..ok() }
    }

    #[tokio::test]
    async fn version_changes_are_recorded_and_alert_only_when_opted_in() {
        for notify in [false, true] {
            let (st, mut m, hits, _) = setup(if notify { "ver-on" } else { "ver-off" }, 1, None).await;
            m.notify_version_change = notify;
            let mut t = Tracker { open: None, failures: 0, version: None, candidate: None };

            step(&st, &m, &mut t, ok_v("1.0")).await;
            assert!(db::latest_version(&st.pool, m.id).await.unwrap().is_none(), "one sighting is not enough");
            step(&st, &m, &mut t, ok_v("1.0")).await; // confirmed: recorded, never alerted (first sighting)
            step(&st, &m, &mut t, ok()).await; // endpoint hiccup: no version, no change
            step(&st, &m, &mut t, ok_v("1.0")).await;
            assert!(hits.lock().unwrap().is_empty());
            assert_eq!(db::list_version_changes(&st.pool, 10).await.unwrap().len(), 1);

            step(&st, &m, &mut t, ok_v("1.1")).await;
            assert_eq!(db::latest_version(&st.pool, m.id).await.unwrap().unwrap().0, "1.0", "unconfirmed");
            step(&st, &m, &mut t, ok_v("1.1")).await;
            let h = hits.lock().unwrap().clone();
            assert_eq!(h.len(), usize::from(notify));
            if notify {
                assert!(h[0].contains("1.0") && h[0].contains("1.1"), "{h:?}");
            }
            assert_eq!(db::latest_version(&st.pool, m.id).await.unwrap().unwrap().0, "1.1");
        }
    }

    #[tokio::test]
    async fn mixed_versions_behind_a_load_balancer_do_not_flap() {
        let (st, mut m, hits, _) = setup("lb", 1, None).await;
        m.notify_version_change = true;
        let mut t = Tracker { open: None, failures: 0, version: None, candidate: None };
        step(&st, &m, &mut t, ok_v("1.0")).await;
        step(&st, &m, &mut t, ok_v("1.0")).await;
        for v in ["1.1", "1.0", "1.1", "1.0", "1.1", "1.0"] {
            step(&st, &m, &mut t, ok_v(v)).await;
        }
        assert!(hits.lock().unwrap().is_empty());
        assert_eq!(db::list_version_changes(&st.pool, 10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn omitted_channels_alerts_every_channel() {
        let (st, m, a, b) = setup("all", 1, None).await;
        let mut t = Tracker { open: None, failures: 0, version: None, candidate: None };
        step(&st, &m, &mut t, CheckResult::down("x")).await;
        assert_eq!((a.lock().unwrap().len(), b.lock().unwrap().len()), (1, 1));
    }

    #[tokio::test]
    async fn monitor_channels_list_limits_alerts() {
        let (st, m, a, b) = setup("route", 1, Some(vec!["a"])).await;
        let mut t = Tracker { open: None, failures: 0, version: None, candidate: None };
        step(&st, &m, &mut t, CheckResult::down("x")).await;
        step(&st, &m, &mut t, ok()).await;
        assert_eq!(a.lock().unwrap().len(), 2, "DOWN and UP go to the listed channel");
        assert!(b.lock().unwrap().is_empty(), "unlisted channel must stay silent");
    }

    #[tokio::test]
    async fn blip_below_threshold_never_alerts() {
        let (st, m, hits, _) = setup("blip", 3, None).await;
        let mut t = Tracker { open: None, failures: 0, version: None, candidate: None };
        step(&st, &m, &mut t, CheckResult::down("x")).await;
        step(&st, &m, &mut t, CheckResult::down("x")).await;
        step(&st, &m, &mut t, ok()).await;
        step(&st, &m, &mut t, CheckResult::down("x")).await;
        step(&st, &m, &mut t, CheckResult::down("x")).await;
        assert!(hits.lock().unwrap().is_empty());
        assert!(db::list_incidents(&st.pool, 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn real_tcp_checker_sees_listener_come_and_go() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let st = test_state("tcp").await;
        let mut m = Monitor {
            id: 1,
            name: "x".into(),
            kind: "tcp".into(),
            target: addr,
            interval_s: 5,
            timeout_s: 1,
            retries: 1,
            config: serde_json::json!({}),
            enabled: true,
            channels: None,
            public: false,
            slug: None,
            notify_version_change: false,
            public_errors: false,
        };
        assert!(checkers::run(&st.http, &m).await.ok);
        drop(l);
        let r = checkers::run(&st.http, &m).await;
        assert!(!r.ok && r.error.is_some());
        m.kind = "bogus".into();
        assert!(!checkers::run(&st.http, &m).await.ok);
    }
}

mod grpc;
mod http;
mod icmp;
mod tcp;

pub use http::parse_status_spec;

use crate::db::Monitor;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct CheckResult {
    pub ok: bool,
    pub latency_ms: Option<i64>,
    pub error: Option<String>,
}

impl CheckResult {
    pub fn up(start: Instant) -> Self {
        Self { ok: true, latency_ms: Some(start.elapsed().as_millis() as i64), error: None }
    }
    pub fn down(msg: impl Into<String>) -> Self {
        Self { ok: false, latency_ms: None, error: Some(msg.into()) }
    }
}

pub async fn run(client: &reqwest::Client, m: &Monitor) -> CheckResult {
    let timeout = Duration::from_secs(m.timeout_s.max(1) as u64);
    // Outer timeout is a backstop so a misbehaving checker can never stall the schedule.
    let fut = async {
        match m.kind.as_str() {
            "http" => http::check(client, m, timeout).await,
            "tcp" => tcp::check(&m.target, timeout).await,
            "icmp" => icmp::check(&m.target, timeout).await,
            "grpc" => grpc::check(m, timeout).await,
            other => CheckResult::down(format!("unknown monitor kind '{other}'")),
        }
    };
    match tokio::time::timeout(timeout + Duration::from_secs(2), fut).await {
        Ok(r) => r,
        Err(_) => CheckResult::down("check timed out"),
    }
}

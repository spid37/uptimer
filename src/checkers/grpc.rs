use super::CheckResult;
use crate::db::Monitor;
use std::time::{Duration, Instant};
use tonic::transport::{ClientTlsConfig, Endpoint};
use tonic_health::pb::{HealthCheckRequest, health_check_response::ServingStatus, health_client::HealthClient};

/// Calls the standard grpc.health.v1.Health/Check.
/// config: { "service": "", "tls": false }
pub async fn check(m: &Monitor, timeout: Duration) -> CheckResult {
    let service = m.config.get("service").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let tls = m.config.get("tls").and_then(|v| v.as_bool()).unwrap_or(false);

    let uri = if m.target.contains("://") {
        m.target.clone()
    } else {
        format!("{}://{}", if tls { "https" } else { "http" }, m.target)
    };
    let mut endpoint = match Endpoint::from_shared(uri) {
        Ok(e) => e.connect_timeout(timeout).timeout(timeout),
        Err(e) => return CheckResult::down(format!("invalid target: {e}")),
    };
    if tls || m.target.starts_with("https://") {
        endpoint = match endpoint.tls_config(ClientTlsConfig::new().with_native_roots()) {
            Ok(e) => e,
            Err(e) => return CheckResult::down(format!("TLS config error: {e}")),
        };
    }

    let start = Instant::now();
    let channel = match endpoint.connect().await {
        Ok(c) => c,
        Err(e) => return CheckResult::down(format!("connect failed: {e}")),
    };
    match HealthClient::new(channel).check(HealthCheckRequest { service }).await {
        Ok(resp) if resp.get_ref().status == ServingStatus::Serving as i32 => CheckResult::up(start),
        Ok(resp) => {
            let name = ServingStatus::try_from(resp.get_ref().status).map(|s| s.as_str_name()).unwrap_or("UNKNOWN");
            CheckResult::down(format!("health status {name}"))
        }
        Err(s) => CheckResult::down(format!("health RPC failed: {} {}", s.code(), s.message())),
    }
}

use super::CheckResult;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;

pub async fn check(target: &str, timeout: Duration) -> CheckResult {
    let start = Instant::now();
    match tokio::time::timeout(timeout, TcpStream::connect(target)).await {
        Ok(Ok(_)) => CheckResult::up(start),
        Ok(Err(e)) => CheckResult::down(format!("connect failed: {e}")),
        Err(_) => CheckResult::down("connect timed out"),
    }
}

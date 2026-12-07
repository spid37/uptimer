use super::CheckResult;
use std::net::IpAddr;
use std::time::{Duration, Instant};
use surge_ping::{Client, Config, ICMP, PingIdentifier, PingSequence};

pub async fn check(target: &str, timeout: Duration) -> CheckResult {
    let ip: IpAddr = match target.parse() {
        Ok(ip) => ip,
        Err(_) => match tokio::net::lookup_host((target, 0)).await {
            Ok(mut addrs) => match addrs.next() {
                Some(a) => a.ip(),
                None => return CheckResult::down("DNS returned no addresses"),
            },
            Err(e) => return CheckResult::down(format!("DNS lookup failed: {e}")),
        },
    };
    let cfg = match ip {
        IpAddr::V4(_) => Config::default(),
        IpAddr::V6(_) => Config::builder().kind(ICMP::V6).build(),
    };
    let client = match Client::new(&cfg) {
        Ok(c) => c,
        Err(e) => return CheckResult::down(format!("cannot open ICMP socket (needs CAP_NET_RAW): {e}")),
    };
    let ident = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH))
        .map(|d| (d.subsec_nanos() & 0xffff) as u16)
        .unwrap_or(0);
    let mut pinger = client.pinger(ip, PingIdentifier(ident)).await;
    pinger.timeout(timeout);
    let start = Instant::now();
    match pinger.ping(PingSequence(0), &[0u8; 16]).await {
        Ok(_) => CheckResult::up(start),
        Err(e) => CheckResult::down(format!("ping failed: {e}")),
    }
}

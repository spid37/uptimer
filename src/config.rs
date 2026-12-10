//! JSON configuration: `monitors.json` (required) and `channels.json` (optional).
//! Everything is validated up front and *all* problems are reported together.

use lettre::{AsyncSmtpTransport, Tokio1Executor, message::Mailbox};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{collections::HashSet, path::Path};

pub const MONITORS_FILE: &str = "monitors.json";
pub const CHANNELS_FILE: &str = "channels.json";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmtpCfg {
    pub url: String,
    pub from: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MonitorsFile {
    monitors: Vec<MonitorCfg>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MonitorCfg {
    name: String,
    kind: String,
    target: String,
    interval_s: Option<i64>,
    timeout_s: Option<i64>,
    retries: Option<i64>,
    enabled: Option<bool>,
    channels: Option<Vec<String>>,
    config: Option<Map<String, Value>>,
    /// Opt in to public badges (`/badge/{slug}/status.svg`). Default: private.
    public: Option<bool>,
    /// URL id for badges; defaults to the slugified name.
    slug: Option<String>,
    /// Alert the monitor's channels when the reported version changes (needs version tracking in `config`).
    notify_version_change: Option<bool>,
    /// Show the full error text on the public dashboard. Default: a short category ("Timed out", "HTTP 503").
    public_errors: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelsFile {
    smtp: Option<SmtpCfg>,
    #[serde(default)]
    channels: Vec<ChannelCfg>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelCfg {
    name: String,
    kind: String,
    target: String,
    enabled: Option<bool>,
}

/// A validated monitor with all defaults applied.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorSpec {
    pub name: String,
    pub kind: String,
    pub target: String,
    pub interval_s: i64,
    pub timeout_s: i64,
    pub retries: i64,
    pub enabled: bool,
    /// `None` = alert every enabled channel.
    pub channels: Option<Vec<String>>,
    pub config: Value,
    /// Badges may show this monitor.
    pub public: bool,
    /// Badge URL id. `Some` only when `public`.
    pub slug: Option<String>,
    /// Send an alert when the tracked version changes.
    pub notify_version_change: bool,
    /// Show full error text publicly (default: category only).
    pub public_errors: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChannelSpec {
    pub name: String,
    pub kind: String,
    pub target: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub monitors: Vec<MonitorSpec>,
    pub channels: Vec<ChannelSpec>,
    pub smtp: Option<SmtpCfg>,
}

/// Read and validate the config directory. `env_smtp` is a fallback when channels.json has no `smtp` block.
pub fn load(dir: &Path, env_smtp: Option<SmtpCfg>) -> Result<Config, Vec<String>> {
    let monitors_path = dir.join(MONITORS_FILE);
    let monitors = match std::fs::read_to_string(&monitors_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(vec![format!(
                "{MONITORS_FILE}: not found at {} (required; use {{\"monitors\": []}} for none)",
                monitors_path.display()
            )]);
        }
        Err(e) => return Err(vec![format!("{MONITORS_FILE}: cannot read {}: {e}", monitors_path.display())]),
    };
    let channels_path = dir.join(CHANNELS_FILE);
    let channels = match std::fs::read_to_string(&channels_path) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(vec![format!("{CHANNELS_FILE}: cannot read {}: {e}", channels_path.display())]),
    };
    parse(&monitors, channels.as_deref(), env_smtp)
}

pub fn parse(monitors_json: &str, channels_json: Option<&str>, env_smtp: Option<SmtpCfg>) -> Result<Config, Vec<String>> {
    let mut errs: Vec<String> = Vec::new();

    let monitors = match serde_json::from_str::<MonitorsFile>(monitors_json) {
        Ok(f) => f.monitors,
        Err(e) => {
            errs.push(format!("{MONITORS_FILE}: {e}"));
            Vec::new()
        }
    };
    let (file_smtp, channels) = match channels_json {
        None => (None, Vec::new()),
        Some(s) => match serde_json::from_str::<ChannelsFile>(s) {
            Ok(f) => (f.smtp, f.channels),
            Err(e) => {
                errs.push(format!("{CHANNELS_FILE}: {e}"));
                (None, Vec::new())
            }
        },
    };
    let smtp = file_smtp.or(env_smtp);
    if let Some(s) = &smtp {
        validate_smtp(s, &mut errs);
    }

    let mut channel_specs = Vec::new();
    let mut channel_names = HashSet::new();
    for (i, c) in channels.iter().enumerate() {
        let ctx = format!("{CHANNELS_FILE}: channels[{i}] '{}'", c.name.trim());
        let name = c.name.trim().to_string();
        if name.is_empty() {
            errs.push(format!("{ctx}: name must not be empty"));
        } else if !channel_names.insert(name.clone()) {
            errs.push(format!("{ctx}: duplicate channel name"));
        }
        validate_channel(c, &ctx, smtp.is_some(), &mut errs);
        channel_specs.push(ChannelSpec {
            name,
            kind: c.kind.clone(),
            target: c.target.trim().to_string(),
            enabled: c.enabled.unwrap_or(true),
        });
    }

    let mut specs = Vec::new();
    let mut monitor_names = HashSet::new();
    let mut slugs: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (i, m) in monitors.iter().enumerate() {
        let name = m.name.trim().to_string();
        let ctx = format!("{MONITORS_FILE}: monitors[{i}] '{name}'");
        if name.is_empty() {
            errs.push(format!("{ctx}: name must not be empty"));
        } else if !monitor_names.insert(name.clone()) {
            errs.push(format!("{ctx}: duplicate monitor name"));
        }
        if let Some(list) = &m.channels {
            for ch in list {
                if !channel_names.contains(ch.trim()) {
                    errs.push(format!(
                        "{ctx}: channels: unknown channel '{ch}' (defined in {CHANNELS_FILE}: {})",
                        names_list(&channel_names)
                    ));
                }
            }
        }
        let mut spec = validate_monitor(m, name, &ctx, &mut errs);
        if spec.public {
            match validate_slug(m.slug.as_deref(), &spec.name) {
                Ok(slug) => {
                    if let Some(other) = slugs.insert(slug.clone(), spec.name.clone()) {
                        errs.push(format!("{ctx}: slug '{slug}' is already used by monitor '{other}'; set a unique \"slug\""));
                    }
                    spec.slug = Some(slug);
                }
                Err(e) => errs.push(format!("{ctx}: slug: {e}")),
            }
        } else if m.slug.is_some() {
            errs.push(format!("{ctx}: slug: only meaningful with \"public\": true"));
        }
        specs.push(spec);
    }

    if errs.is_empty() { Ok(Config { monitors: specs, channels: channel_specs, smtp }) } else { Err(errs) }
}

fn names_list(names: &HashSet<String>) -> String {
    if names.is_empty() {
        return "none".into();
    }
    let mut v: Vec<_> = names.iter().cloned().collect();
    v.sort();
    v.join(", ")
}

fn validate_smtp(s: &SmtpCfg, errs: &mut Vec<String>) {
    if let Err(e) = AsyncSmtpTransport::<Tokio1Executor>::from_url(&s.url) {
        errs.push(format!("{CHANNELS_FILE}: smtp.url: invalid SMTP URL ({e}); expected e.g. smtps://user:pass@host:465"));
    }
    if s.from.parse::<Mailbox>().is_err() {
        errs.push(format!("{CHANNELS_FILE}: smtp.from: '{}' is not a valid sender (e.g. Uptimer <alerts@example.com>)", s.from));
    }
}

fn validate_channel(c: &ChannelCfg, ctx: &str, have_smtp: bool, errs: &mut Vec<String>) {
    let target = c.target.trim();
    match c.kind.as_str() {
        "discord" | "slack" => match url::Url::parse(target) {
            Ok(u) if u.scheme() == "https" && u.host_str().is_some() => {}
            _ => errs.push(format!("{ctx}: target: {} channels need a full https:// webhook URL", c.kind)),
        },
        "email" => {
            if target.parse::<lettre::Address>().is_err() {
                errs.push(format!("{ctx}: target: '{target}' is not a valid email address"));
            }
            if !have_smtp {
                errs.push(format!(
                    "{ctx}: email channels need an \"smtp\" block in {CHANNELS_FILE} (or UPTIMER_SMTP_URL and UPTIMER_SMTP_FROM)"
                ));
            }
        }
        other => errs.push(format!("{ctx}: kind: '{other}' is not one of discord, slack, email")),
    }
}

fn validate_monitor(m: &MonitorCfg, name: String, ctx: &str, errs: &mut Vec<String>) -> MonitorSpec {
    let target = m.target.trim().to_string();
    let interval_s = m.interval_s.unwrap_or(60);
    let timeout_s = m.timeout_s.unwrap_or_else(|| 10.min(interval_s.max(1)));
    let retries = m.retries.unwrap_or(2);

    if interval_s < 5 {
        errs.push(format!("{ctx}: interval_s: must be at least 5 (got {interval_s})"));
    }
    if timeout_s < 1 || timeout_s > interval_s.max(1) {
        errs.push(format!("{ctx}: timeout_s: must be between 1 and interval_s ({interval_s}), got {timeout_s}"));
    }
    if retries < 1 {
        errs.push(format!("{ctx}: retries: must be at least 1 (got {retries})"));
    }

    let config = m.config.clone().unwrap_or_default();
    match m.kind.as_str() {
        "http" => {
            if let Err(e) = check_http_url(&target) {
                errs.push(format!("{ctx}: target: {e}"));
            }
            check_config(&config, ctx, &["method", "expected_status", "keyword", "version_url", "version_field"], errs);
            if let Some(v) = config.get("method") {
                match v.as_str() {
                    Some(s) if reqwest::Method::from_bytes(s.to_uppercase().as_bytes()).is_ok() => {}
                    _ => errs.push(format!("{ctx}: config.method: must be a valid HTTP method string, got {v}")),
                }
            }
            if let Some(v) = config.get("expected_status") {
                match v.as_str().map(crate::checkers::parse_status_spec) {
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        errs.push(format!("{ctx}: config.expected_status: {e} (use e.g. \"200\", \"200-399\" or \"200-299,401\")"))
                    }
                    None => errs.push(format!("{ctx}: config.expected_status: must be a string like \"200-399\", got {v}")),
                }
            }
            if config.get("keyword").is_some_and(|v| !v.is_string()) {
                errs.push(format!("{ctx}: config.keyword: must be a string"));
            }
            match config.get("version_url").map(|v| v.as_str()) {
                None => {}
                Some(Some(u)) => {
                    if let Err(e) = check_http_url(u) {
                        errs.push(format!("{ctx}: config.version_url: {e}"));
                    }
                }
                Some(None) => errs.push(format!("{ctx}: config.version_url: must be a string URL")),
            }
            if let Some(v) = config.get("version_field") {
                let ok = v.as_str().is_some_and(|s| {
                    !s.is_empty()
                        && s.len() <= 100
                        && s.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
                });
                if !ok {
                    errs.push(format!("{ctx}: config.version_field: must be a dotted path like \"version\" or \"build.version\", got {v}"));
                }
            }
        }
        "tcp" => {
            if let Err(e) = check_host_port(&target) {
                errs.push(format!("{ctx}: target: {e}"));
            }
            check_config(&config, ctx, &[], errs);
        }
        "icmp" => {
            if let Err(e) = check_host(&target) {
                errs.push(format!("{ctx}: target: {e}"));
            }
            check_config(&config, ctx, &[], errs);
        }
        "grpc" => {
            let r = if target.contains("://") { check_http_url(&target) } else { check_host_port(&target) };
            if let Err(e) = r {
                errs.push(format!("{ctx}: target: {e} (gRPC targets are host:port or an http(s):// URL)"));
            }
            check_config(&config, ctx, &["service", "tls"], errs);
            if config.get("service").is_some_and(|v| !v.is_string()) {
                errs.push(format!("{ctx}: config.service: must be a string"));
            }
            if config.get("tls").is_some_and(|v| !v.is_boolean()) {
                errs.push(format!("{ctx}: config.tls: must be true or false"));
            }
        }
        other => errs.push(format!("{ctx}: kind: '{other}' is not one of http, tcp, icmp, grpc")),
    }
    let tracks_version = m.kind == "http" && (config.contains_key("version_url") || config.contains_key("version_field"));
    if m.notify_version_change.unwrap_or(false) && !tracks_version {
        errs.push(format!("{ctx}: notify_version_change: needs config.version_url or config.version_field on an http monitor"));
    }

    MonitorSpec {
        name,
        kind: m.kind.clone(),
        target,
        interval_s,
        timeout_s,
        retries,
        enabled: m.enabled.unwrap_or(true),
        channels: m.channels.as_ref().map(|l| l.iter().map(|s| s.trim().to_string()).collect()),
        config: Value::Object(config),
        public: m.public.unwrap_or(false),
        slug: None,
        notify_version_change: m.notify_version_change.unwrap_or(false),
        public_errors: m.public_errors.unwrap_or(false),
    }
}

/// Lowercase, non-alphanumerics collapsed to single dashes, trimmed.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// An explicit slug must already be clean; a missing one is derived from the monitor name.
fn validate_slug(explicit: Option<&str>, name: &str) -> Result<String, String> {
    let slug = match explicit {
        Some(s) => {
            let s = s.trim();
            if s.is_empty()
                || s.len() > 40
                || !s.chars().all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-'))
                || s.starts_with('-')
                || s.ends_with('-')
            {
                return Err(format!("'{s}' must be 1-40 characters of a-z, 0-9 and '-' (not starting or ending with '-')"));
            }
            s.to_string()
        }
        None => {
            let s = slugify(name);
            if s.is_empty() {
                return Err("cannot derive a slug from the name; set an explicit \"slug\"".into());
            }
            s.chars().take(40).collect::<String>().trim_end_matches('-').to_string()
        }
    };
    Ok(slug)
}

fn check_config(config: &Map<String, Value>, ctx: &str, allowed: &[&str], errs: &mut Vec<String>) {
    for key in config.keys() {
        if !allowed.contains(&key.as_str()) {
            let allowed = if allowed.is_empty() { "none".to_string() } else { allowed.join(", ") };
            errs.push(format!("{ctx}: config.{key}: unknown option (allowed for this kind: {allowed})"));
        }
    }
}

fn check_http_url(t: &str) -> Result<(), String> {
    if !(t.starts_with("http://") || t.starts_with("https://")) {
        return Err(format!("must be a full URL starting with http:// or https:// (e.g. https://{t})"));
    }
    match url::Url::parse(t) {
        Ok(u) if u.host_str().is_some() => Ok(()),
        Ok(_) => Err("URL has no host".into()),
        Err(e) => Err(format!("invalid URL: {e}")),
    }
}

fn host_chars_ok(h: &str) -> bool {
    !h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn check_host_port(t: &str) -> Result<(), String> {
    let (host, port) = t.rsplit_once(':').ok_or("must be host:port (e.g. db.internal:5432)")?;
    let host_ok = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) => v6.parse::<std::net::Ipv6Addr>().is_ok(),
        None => host_chars_ok(host),
    };
    if !host_ok {
        return Err(format!("host '{host}' is not valid; expected host:port with no scheme or path"));
    }
    match port.parse::<u16>() {
        Ok(p) if p > 0 => Ok(()),
        _ => Err(format!("invalid port '{port}' (must be 1-65535)")),
    }
}

fn check_host(t: &str) -> Result<(), String> {
    if t.parse::<std::net::IpAddr>().is_ok() || host_chars_ok(t) {
        Ok(())
    } else {
        Err(format!("'{t}' must be a hostname or IP address (no scheme, port or path)"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOOK: &str = "https://discord.com/api/webhooks/1/abc";

    fn mons(body: &str) -> String {
        format!(r#"{{"monitors":[{body}]}}"#)
    }
    fn errs_of(monitors: &str, channels: Option<&str>) -> Vec<String> {
        parse(monitors, channels, None).unwrap_err()
    }
    fn has(errs: &[String], needle: &str) -> bool {
        errs.iter().any(|e| e.contains(needle))
    }

    #[test]
    fn valid_config_applies_defaults() {
        let m = mons(
            r#"{"name":"Web","kind":"http","target":"https://example.com"},
                        {"name":"DB","kind":"tcp","target":"db.internal:5432","interval_s":30,"retries":3},
                        {"name":"NAS","kind":"icmp","target":"192.168.1.10"},
                        {"name":"API","kind":"grpc","target":"api.internal:50051","config":{"service":"x","tls":true}}"#,
        );
        let c = parse(&m, None, None).unwrap();
        assert_eq!(c.monitors.len(), 4);
        let web = &c.monitors[0];
        assert_eq!((web.interval_s, web.timeout_s, web.retries, web.enabled), (60, 10, 2, true));
        assert_eq!(web.channels, None);
        assert_eq!(c.monitors[1].interval_s, 30);
        assert!(c.channels.is_empty());
    }

    #[test]
    fn short_interval_clamps_default_timeout() {
        let c = parse(&mons(r#"{"name":"a","kind":"tcp","target":"h:1","interval_s":5}"#), None, None).unwrap();
        assert_eq!(c.monitors[0].timeout_s, 5);
    }

    #[test]
    fn empty_monitor_list_is_valid() {
        assert!(parse(r#"{"monitors":[]}"#, None, None).unwrap().monitors.is_empty());
    }

    #[test]
    fn syntax_error_reports_position() {
        let e = errs_of("{\n \"monitors\": [\n  {oops}", None);
        assert!(has(&e, "monitors.json") && has(&e, "line 3"), "{e:?}");
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let e = errs_of(&mons(r#"{"name":"a","kind":"tcp","target":"h:1","intervall_s":5}"#), None);
        assert!(has(&e, "unknown field `intervall_s`"), "{e:?}");
        let e = errs_of(r#"{"monitors":[],"extra":1}"#, None);
        assert!(has(&e, "unknown field `extra`"), "{e:?}");
    }

    #[test]
    fn http_target_needs_scheme() {
        let e = errs_of(&mons(r#"{"name":"site","kind":"http","target":"example.com"}"#), None);
        assert!(has(&e, "monitors[0] 'site'") && has(&e, "https://example.com"), "{e:?}");
    }

    #[test]
    fn target_rules_per_kind() {
        let bad = [
            r#"{"name":"a","kind":"tcp","target":"host"}"#,
            r#"{"name":"b","kind":"tcp","target":"host:99999"}"#,
            r#"{"name":"c","kind":"tcp","target":"https://host:80"}"#,
            r#"{"name":"d","kind":"icmp","target":"http://host"}"#,
            r#"{"name":"e","kind":"grpc","target":"host"}"#,
            r#"{"name":"f","kind":"nope","target":"host"}"#,
        ];
        for b in bad {
            assert!(parse(&mons(b), None, None).is_err(), "should reject {b}");
        }
        let good = [
            r#"{"name":"a","kind":"tcp","target":"[::1]:80"}"#,
            r#"{"name":"b","kind":"icmp","target":"::1"}"#,
            r#"{"name":"c","kind":"grpc","target":"https://api.example.com"}"#,
        ];
        for g in good {
            assert!(parse(&mons(g), None, None).is_ok(), "should accept {g}");
        }
    }

    #[test]
    fn numeric_ranges_checked() {
        let e = errs_of(&mons(r#"{"name":"a","kind":"tcp","target":"h:1","interval_s":2,"timeout_s":9,"retries":0}"#), None);
        assert!(has(&e, "interval_s") && has(&e, "timeout_s") && has(&e, "retries"), "{e:?}");
    }

    #[test]
    fn config_options_validated() {
        let e = errs_of(
            &mons(
                r#"{"name":"a","kind":"http","target":"https://x.io","config":{"method":"FETCH ME","expected_status":"2xx","keyword":5,"bogus":1}}"#,
            ),
            None,
        );
        assert!(
            has(&e, "config.method") && has(&e, "config.expected_status") && has(&e, "config.keyword") && has(&e, "config.bogus"),
            "{e:?}"
        );
        let e = errs_of(&mons(r#"{"name":"a","kind":"grpc","target":"h:1","config":{"tls":"yes","service":1}}"#), None);
        assert!(has(&e, "config.tls") && has(&e, "config.service"), "{e:?}");
        let e = errs_of(&mons(r#"{"name":"a","kind":"tcp","target":"h:1","config":{"keyword":"x"}}"#), None);
        assert!(has(&e, "config.keyword: unknown option"), "{e:?}");
    }

    #[test]
    fn duplicate_and_empty_names() {
        let e = errs_of(
            &mons(
                r#"{"name":"a","kind":"tcp","target":"h:1"},{"name":" a ","kind":"tcp","target":"h:2"},{"name":"","kind":"tcp","target":"h:3"}"#,
            ),
            None,
        );
        assert!(has(&e, "duplicate monitor name") && has(&e, "name must not be empty"), "{e:?}");
    }

    #[test]
    fn channels_validated() {
        let ch = format!(
            r#"{{"channels":[
                {{"name":"ok","kind":"discord","target":"{HOOK}"}},
                {{"name":"ok","kind":"slack","target":"http://insecure.example/hook"}},
                {{"name":"m","kind":"email","target":"not-an-email"}},
                {{"name":"x","kind":"sms","target":"1"}}]}}"#
        );
        let e = errs_of(r#"{"monitors":[]}"#, Some(&ch));
        assert!(has(&e, "duplicate channel name"), "{e:?}");
        assert!(has(&e, "https:// webhook URL"), "{e:?}");
        assert!(has(&e, "not a valid email address") && has(&e, "need an \"smtp\" block"), "{e:?}");
        assert!(has(&e, "'sms' is not one of"), "{e:?}");
    }

    #[test]
    fn email_channel_ok_with_file_or_env_smtp() {
        let smtp = r#""smtp":{"url":"smtps://u:p@smtp.example.com:465","from":"Uptimer <a@example.com>"}"#;
        let ch = format!(r#"{{{smtp},"channels":[{{"name":"me","kind":"email","target":"me@example.com"}}]}}"#);
        assert!(parse(r#"{"monitors":[]}"#, Some(&ch), None).is_ok());

        let no_block = r#"{"channels":[{"name":"me","kind":"email","target":"me@example.com"}]}"#;
        let env = SmtpCfg { url: "smtps://u:p@smtp.example.com:465".into(), from: "a@example.com".into() };
        assert!(parse(r#"{"monitors":[]}"#, Some(no_block), Some(env)).is_ok());
    }

    #[test]
    fn bad_smtp_reported() {
        let ch = r#"{"smtp":{"url":"not a url","from":"???"},"channels":[]}"#;
        let e = errs_of(r#"{"monitors":[]}"#, Some(ch));
        assert!(has(&e, "smtp.url") && has(&e, "smtp.from"), "{e:?}");
    }

    #[test]
    fn monitor_channel_references_are_checked() {
        let ch = format!(r#"{{"channels":[{{"name":"a","kind":"discord","target":"{HOOK}"}}]}}"#);
        let e = errs_of(&mons(r#"{"name":"x","kind":"tcp","target":"h:1","channels":["a","ghost"]}"#), Some(&ch));
        assert!(has(&e, "unknown channel 'ghost'") && !has(&e, "unknown channel 'a'"), "{e:?}");
        let c = parse(&mons(r#"{"name":"x","kind":"tcp","target":"h:1","channels":["a"]}"#), Some(&ch), None).unwrap();
        assert_eq!(c.monitors[0].channels, Some(vec!["a".to_string()]));
    }

    #[test]
    fn all_errors_are_reported_together() {
        let ch = r#"{"channels":[{"name":"x","kind":"sms","target":"1"}]}"#;
        let m = mons(r#"{"name":"a","kind":"http","target":"nope"},{"name":"b","kind":"tcp","target":"nope"}"#);
        let e = errs_of(&m, Some(ch));
        assert!(e.len() >= 3, "{e:?}");
    }

    #[test]
    fn load_requires_monitors_file_but_not_channels() {
        let dir = std::env::temp_dir().join(format!("uptimer-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let e = load(&dir, None).unwrap_err();
        assert!(has(&e, "monitors.json: not found"), "{e:?}");
        std::fs::write(dir.join(MONITORS_FILE), r#"{"monitors":[]}"#).unwrap();
        assert!(load(&dir, None).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ok_monitors(json: &str) -> Vec<MonitorSpec> {
        parse(json, None, None).expect("valid").monitors
    }

    #[test]
    fn badges_are_private_by_default_and_slug_is_derived_from_the_name() {
        let m = ok_monitors(
            r#"{"monitors":[
            {"name":"Main Site","kind":"http","target":"https://a.example"},
            {"name":"My API (v2)!","kind":"http","target":"https://b.example","public":true},
            {"name":"Pinned","kind":"http","target":"https://c.example","public":true,"slug":"custom-id"}]}"#,
        );
        assert!(!m[0].public && m[0].slug.is_none());
        assert_eq!(m[1].slug.as_deref(), Some("my-api-v2"));
        assert_eq!(m[2].slug.as_deref(), Some("custom-id"));
    }

    #[test]
    fn bad_and_duplicate_slugs_are_reported() {
        let e = errs_of(
            r#"{"monitors":[
            {"name":"A","kind":"http","target":"https://a.example","public":true,"slug":"Bad Slug"},
            {"name":"B","kind":"http","target":"https://b.example","public":true,"slug":"same"},
            {"name":"C","kind":"http","target":"https://c.example","public":true,"slug":"same"},
            {"name":"!!!","kind":"http","target":"https://d.example","public":true},
            {"name":"E","kind":"http","target":"https://e.example","slug":"orphan"}]}"#,
            None,
        )
        .join("\n");
        assert!(e.contains("'Bad Slug' must be"), "{e}");
        assert!(e.contains("slug 'same' is already used by monitor 'B'"), "{e}");
        assert!(e.contains("cannot derive a slug"), "{e}");
        assert!(e.contains("only meaningful with"), "{e}");
    }

    #[test]
    fn private_monitors_may_share_a_slugified_name() {
        // Only public monitors need unique slugs: "A b" and "a-b" are fine while neither is public.
        assert_eq!(
            ok_monitors(r#"{"monitors":[{"name":"A b","kind":"tcp","target":"h:1"},{"name":"a-b","kind":"tcp","target":"h:2"}]}"#).len(),
            2
        );
    }

    #[test]
    fn version_tracking_options_are_validated() {
        let m = ok_monitors(
            r#"{"monitors":[
            {"name":"a","kind":"http","target":"https://a.example","notify_version_change":true,
             "config":{"version_url":"https://a.example/version","version_field":"build.version"}},
            {"name":"b","kind":"http","target":"https://b.example","config":{"version_field":"version"}}]}"#,
        );
        assert!(m[0].notify_version_change && !m[1].notify_version_change);
        let e = errs_of(
            r#"{"monitors":[
            {"name":"a","kind":"http","target":"https://a.example","config":{"version_url":"nope"}},
            {"name":"b","kind":"http","target":"https://b.example","config":{"version_field":"a..b"}},
            {"name":"c","kind":"http","target":"https://c.example","config":{"version_field":5}},
            {"name":"d","kind":"http","target":"https://d.example","notify_version_change":true},
            {"name":"e","kind":"tcp","target":"h:1","config":{"version_field":"v"}}]}"#,
            None,
        )
        .join("\n");
        assert!(e.contains("config.version_url"), "{e}");
        assert_eq!(e.matches("config.version_field: must be a dotted path").count(), 2, "{e}");
        assert!(e.contains("'d'") && e.contains("notify_version_change: needs"), "{e}");
        assert!(e.contains("config.version_field: unknown option"), "{e}");
    }
}

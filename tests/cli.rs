//! End-to-end checks of the `uptimer validate` subcommand using the real binary.
use std::{fs, path::PathBuf, process::Command};

fn dir(name: &str, monitors: &str, channels: Option<&str>) -> PathBuf {
    let d = std::env::temp_dir().join(format!("uptimer-cli-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("monitors.json"), monitors).unwrap();
    if let Some(c) = channels {
        fs::write(d.join("channels.json"), c).unwrap();
    }
    d
}

fn validate(d: &PathBuf) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_uptimer"))
        .args(["validate", "--dir"])
        .arg(d)
        .env_remove("UPTIMER_CONFIG_DIR")
        .env_remove("UPTIMER_SMTP_URL")
        .env_remove("UPTIMER_SMTP_FROM")
        .output()
        .unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
}

#[test]
fn valid_config_exits_zero() {
    let d = dir(
        "ok",
        r#"{"monitors":[{"name":"w","kind":"http","target":"https://example.com","channels":["ops"]}]}"#,
        Some(r#"{"channels":[{"name":"ops","kind":"slack","target":"https://hooks.slack.com/services/T/B/x"}]}"#),
    );
    let (ok, out, err) = validate(&d);
    assert!(ok, "{err}");
    assert!(out.contains("OK: 1 monitors, 1 channels"), "{out}");
}

#[test]
fn invalid_config_exits_nonzero_and_lists_every_error() {
    let d = dir(
        "bad",
        r#"{"monitors":[{"name":"s3r","kind":"http","target":"s3r.dev"},{"name":"db","kind":"tcp","target":"nohost"}]}"#,
        Some(r#"{"channels":[{"name":"x","kind":"pager","target":"1"}]}"#),
    );
    let (ok, _out, err) = validate(&d);
    assert!(!ok);
    assert!(err.contains("3 error(s)"), "{err}");
    assert!(err.contains("monitors[0] 's3r'") && err.contains("https://s3r.dev"), "{err}");
    assert!(err.contains("monitors[1] 'db'") && err.contains("host:port"), "{err}");
    assert!(err.contains("channels.json: channels[0] 'x'"), "{err}");
}

#[test]
fn missing_monitors_file_fails() {
    let d = std::env::temp_dir().join(format!("uptimer-cli-empty-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let (ok, _o, err) = validate(&d);
    assert!(!ok && err.contains("monitors.json: not found"), "{err}");
}

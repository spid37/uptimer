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
        r#"{"monitors":[{"name":"site","kind":"http","target":"example.com"},{"name":"db","kind":"tcp","target":"nohost"}]}"#,
        Some(r#"{"channels":[{"name":"x","kind":"pager","target":"1"}]}"#),
    );
    let (ok, _out, err) = validate(&d);
    assert!(!ok);
    assert!(err.contains("3 error(s)"), "{err}");
    assert!(err.contains("monitors[0] 'site'") && err.contains("https://example.com"), "{err}");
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

#[test]
fn healthcheck_reflects_whether_healthz_answers() {
    use std::io::{Read, Write};
    let run =
        |bind: &str| Command::new(env!("CARGO_BIN_EXE_uptimer")).arg("healthcheck").env("UPTIMER_BIND", bind).status().unwrap().success();
    // Nothing listening: unhealthy.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = free.local_addr().unwrap().to_string();
    drop(free);
    assert!(!run(&dead));
    // A server that answers 200 on /healthz: healthy; one that answers 500: unhealthy.
    for (reply, want) in [("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok", true), ("HTTP/1.1 500 Oops\r\n\r\n", false)] {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut b = [0u8; 256];
            let _ = c.read(&mut b);
            c.write_all(reply.as_bytes()).unwrap();
        });
        assert_eq!(run(&addr), want);
        h.join().unwrap();
    }
}

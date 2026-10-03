//! End-to-end analytics gating: `rig config analytics off` must stop every send,
//! and trivial commands must never reach the collector.
//!
//! Each test points `ingest_url` at a local counting HTTP listener, so the
//! assertion is "was a request made", not "did production receive telemetry".

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

use assert_cmd::Command;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-analytics-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A minimal HTTP server that counts accepted connections and returns 200.
fn spawn_counting_server() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let recorder = count.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                continue;
            };
            recorder.fetch_add(1, Ordering::SeqCst);
            let mut buffer = [0u8; 8192];
            let _ = stream.read(&mut buffer);
            let body = b"{\"success\":true}";
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    (format!("http://{addr}"), count)
}

fn rig(dir: &Path, host: &str, enabled: bool) -> Command {
    let config = dir.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[analytics]\nenabled = {enabled}\ningest_url = \"{host}\"\nwrite_key = \"test-key\"\n"
        ),
    )
    .unwrap();
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env("HOME", dir.join("home"))
        .env("RIG_USER_CONFIG", &config)
        .env("RIG_CONFIG_DIR", dir.join("config"))
        .env("RIG_DATA_DIR", dir.join("data"))
        .env("RIG_CACHE_DIR", dir.join("cache"))
        .env_remove("KIT_USER_CONFIG")
        .env_remove("KIT_DATA_DIR")
        .env_remove("KIT_CONFIG_DIR")
        .env_remove("KIT_CACHE_DIR")
        .env_remove("RIG_ROOT")
        .env_remove("COLLECTOR_ANALYTICS_INGEST_URL")
        .env_remove("COLLECTOR_ANALYTICS_WRITE_KEY")
        .env_remove("RIG_VERSION")
        .current_dir(dir);
    cmd
}

#[test]
fn enabled_posts_the_command_completion() {
    let dir = temp_dir("enabled");
    let (host, count) = spawn_counting_server();

    rig(&dir, &host, true)
        .args(["inspect", "nope"])
        .assert()
        .failure()
        .code(1);
    assert!(
        count.load(Ordering::SeqCst) >= 1,
        "expected the collector to be called"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disabled_sends_nothing() {
    let dir = temp_dir("disabled");
    let (host, count) = spawn_counting_server();

    rig(&dir, &host, false)
        .args(["inspect", "nope"])
        .assert()
        .failure();

    assert_eq!(
        count.load(Ordering::SeqCst),
        0,
        "disabled must not dispatch"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `rig version` is a launch-time-critical command: enabling telemetry must not
/// start tokio, touch the collector, or wait on it.
#[test]
fn version_never_posts_even_when_enabled() {
    let dir = temp_dir("version");
    let (host, count) = spawn_counting_server();

    let started = std::time::Instant::now();
    let assert = rig(&dir, &host, true).args(["version"]).assert().success();
    let elapsed = started.elapsed();

    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    assert!(stdout.starts_with("version: "), "got: {stdout:?}");
    assert_eq!(
        count.load(Ordering::SeqCst),
        0,
        "rig version must not post telemetry"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(1500),
        "rig version took {elapsed:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The same bound holds when the collector is unreachable, not just silent.
#[test]
fn version_returns_quickly_even_with_an_unreachable_collector() {
    let dir = temp_dir("version-unreachable");
    let started = std::time::Instant::now();
    rig(&dir, "http://127.0.0.1:1", true)
        .args(["version"])
        .assert()
        .success();
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1500),
        "rig version stalled on an unreachable collector"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn first_run_prints_the_four_line_telemetry_notice() {
    let dir = temp_dir("notice");
    let (host, _count) = spawn_counting_server();

    let assert = rig(&dir, &host, true)
        .args(["inspect", "nope"])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();

    for line in [
        "rig: anonymous telemetry is enabled by default.",
        "Collected:",
        "Never collected:",
        "Disable with `rig config analytics off`.",
    ] {
        assert!(
            stderr.contains(line),
            "missing notice line {line:?}: {stderr:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

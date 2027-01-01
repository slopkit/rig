//! End-to-end analytics gating: `rig config analytics off` must stop every send,
//! and trivial commands must never reach the collector.
//!
//! Each test points `ingest_url` at a local counting HTTP listener, so the
//! assertion is "was a request made", not "did production receive telemetry".

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::Duration;

mod common;

/// How long a test waits for something that happens after the command exited.
const PATIENCE: Duration = Duration::from_secs(60);

/// A minimal HTTP server that hands back every request it gets and answers 200.
fn collector() -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (seen, requests) = channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 8192];
            while !is_complete(&request) {
                match stream.read(&mut buffer) {
                    Ok(read) if read > 0 => request.extend_from_slice(&buffer[..read]),
                    _ => break,
                }
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            let request = String::from_utf8_lossy(&request).into_owned();
            if seen.send(request).is_err() {
                return;
            }
        }
    });
    (format!("http://{addr}"), requests)
}

fn is_complete(request: &[u8]) -> bool {
    let text = String::from_utf8_lossy(request).to_lowercase();
    text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
        head.lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .is_some_and(|length| body.len() >= length.parse().unwrap())
    })
}

/// A collector that accepts connections and never answers, so the child that
/// sends the events lives until its time is up.
#[cfg(target_os = "linux")]
fn silent_collector() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || listener.incoming().collect::<Vec<_>>());
    format!("http://{addr}")
}

/// A `rig` command whose user config points telemetry at `host`. It gets no
/// variable of the machine but `PATH`: a proxy or an opt-out set there counts.
fn rig_with_collector(dir: &Path, host: &str, enabled: bool) -> assert_cmd::Command {
    let config = common::user_config_path(dir);
    let body = format!(
        "[analytics]\nenabled = {enabled}\ningest_url = \"{host}\"\nwrite_key = \"test-key\"\n"
    );
    std::fs::write(&config, body).unwrap();
    let mut command = assert_cmd::Command::cargo_bin("rig").unwrap();
    command.env_clear();
    command.envs(std::env::var_os("PATH").map(|path| ("PATH", path)));
    common::isolate(&mut command, dir);
    command.env("RIG_USER_CONFIG", config);
    command
}

#[test]
fn enabled_posts_the_command_completion() {
    let dir = common::temp_dir("analytics-enabled");
    let (host, requests) = collector();

    rig_with_collector(&dir, &host, true)
        .args(["inspect", "nope"])
        .assert()
        .failure()
        .code(1);

    let events = requests.recv_timeout(PATIENCE).unwrap();
    let metrics = requests.recv_timeout(PATIENCE).unwrap();
    assert!(events.starts_with("POST /v1/batch "), "{events}");
    assert_eq!(events.matches("cli.command.completed").count(), 1);
    assert!(events.contains(r#""command":"inspect""#), "{events}");
    assert!(metrics.starts_with("POST /v1/metrics "), "{metrics}");
    assert!(metrics.contains("rig.cli.command_count"), "{metrics}");
    // No argument, and nothing about the child that sent them.
    for request in [&events, &metrics] {
        assert!(!request.contains("nope"), "{request}");
        assert!(!request.contains("__rig-telemetry"), "{request}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// `rig version` is a launch-time-critical command: enabling telemetry must not
/// start a child, tokio, or touch the collector.
#[test]
fn version_never_posts_even_when_enabled() {
    let dir = common::temp_dir("analytics-version");
    let (host, requests) = collector();

    let started = std::time::Instant::now();
    let assert = rig_with_collector(&dir, &host, true)
        .args(["version"])
        .assert()
        .success();
    let elapsed = started.elapsed();

    let stdout = common::stdout_of(&assert);
    assert!(stdout.starts_with("version: "), "got: {stdout:?}");
    assert!(
        requests.recv_timeout(Duration::from_millis(500)).is_err(),
        "rig version must not post telemetry"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(1500),
        "rig version took {elapsed:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn first_run_prints_the_four_line_telemetry_notice() {
    let dir = common::temp_dir("analytics-notice");
    let (host, _requests) = collector();

    let assert = rig_with_collector(&dir, &host, true)
        .args(["inspect", "nope"])
        .assert()
        .failure();
    let stderr = common::stderr_of(&assert);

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

/// The child ends even when its input never does.
#[cfg(target_os = "linux")]
#[test]
fn the_child_has_a_time_limit_of_its_own() {
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("rig"))
        .arg("__rig-telemetry")
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let _open = child.stdin.take();
    let deadline = std::time::Instant::now() + PATIENCE;
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("still running");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// The process that sends the events, seen from outside. Linux only: elsewhere
/// the command sends them itself.
#[cfg(target_os = "linux")]
mod child {
    use super::*;
    use std::fs;
    use std::os::linux::net::SocketAddrExt as _;
    use std::os::unix::fs::MetadataExt as _;
    use std::os::unix::net::{SocketAddr, UnixListener};
    use std::path::PathBuf;
    use std::sync::{Mutex, PoisonError};

    /// These tests start children, or take the places children need.
    static PLACES: Mutex<()> = Mutex::new(());

    /// A proxy variable reaches the child, so it can tell whose child it is.
    fn mark(dir: &Path) -> String {
        dir.display().to_string()
    }

    fn strings(file: PathBuf) -> Option<Vec<String>> {
        let raw = String::from_utf8_lossy(&fs::read(file).ok()?).into_owned();
        Some(raw.split_terminator('\0').map(str::to_string).collect())
    }

    /// The `/proc` directory of a child started by a command in `dir`.
    fn find(dir: &Path) -> Option<PathBuf> {
        let variable = format!("NO_PROXY={}", mark(dir));
        fs::read_dir("/proc").unwrap().flatten().find_map(|entry| {
            let process = entry.path();
            let has = |file: &str, text: &str| {
                strings(process.join(file)).is_some_and(|all| all.iter().any(|s| s == text))
            };
            (has("cmdline", "__rig-telemetry") && has("environ", &variable)).then_some(process)
        })
    }

    /// In a container the command sends its events itself.
    fn in_a_container() -> bool {
        let init = fs::read_to_string("/proc/1/comm").unwrap_or_default();
        !["systemd", "init"].contains(&init.trim_end())
    }

    #[test]
    fn it_outlives_the_command_and_holds_nothing_of_it() {
        let _alone = PLACES.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = common::temp_dir("analytics-child");
        let host = silent_collector();
        // It lives for a second at most; on a busy machine that can be over
        // before the look at it is.
        let seen = (0..20).find_map(|_| {
            let mut command = rig_with_collector(&dir, &host, true);
            command.env("NO_PROXY", mark(&dir));
            command.env("SOME_TOKEN", "secret-value");
            // Like a caller that holds a lock on descriptor 9.
            let program = command.get_program().to_owned();
            let mut shell = assert_cmd::Command::new("sh");
            shell.args(["-c", r#""$0" inspect nope 9>&1"#]).arg(program);
            shell.env_clear().envs(
                command
                    .get_envs()
                    .filter_map(|(key, value)| Some((key, value?))),
            );
            // Returns when nobody holds the command's output any more.
            shell.current_dir(&dir).output().unwrap();
            let process = find(&dir)?;
            let stat = fs::read_to_string(process.join("stat")).ok()?;
            let arguments = strings(process.join("cmdline"))?;
            let variables = strings(process.join("environ"))?;
            let link = |name: &str| {
                let target = fs::read_link(process.join(name)).ok()?;
                Some(target.display().to_string())
            };
            let streams = [link("cwd")?, link("fd/2")?];
            let lent = link("fd/9");
            Some((process, stat, arguments, variables, streams, lent))
        });
        if in_a_container() {
            assert!(seen.is_none(), "a child in a container");
            return;
        }
        let (process, stat, arguments, variables, streams, lent) =
            seen.expect("no child after the command");

        // `pid (comm) state ppid pgrp session tty`
        let pid = process.file_name().unwrap().to_str().unwrap();
        let fields: Vec<&str> = stat.rsplit_once(") ").unwrap().1.split(' ').collect();
        assert_eq!(fields[3], pid, "not a session of its own: {stat}");
        assert_eq!(fields[4], "0", "has a terminal: {stat}");
        assert_eq!(streams, ["/", "/dev/null"]);
        assert!(
            !lent.is_some_and(|target| target.starts_with("pipe:")),
            "holds a descriptor of the command's caller"
        );
        assert_eq!(arguments, ["rig", "__rig-telemetry"]);
        assert_eq!(variables, [format!("NO_PROXY={}", mark(&dir))]);

        let _ = fs::remove_dir_all(&dir);
    }

    /// With as many children as there may be, a command sends its own events,
    /// as it does wherever a child cannot be started.
    #[test]
    fn without_a_free_place_the_command_sends_the_events_itself() {
        let _alone = PLACES.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = common::temp_dir("analytics-places");
        let user = fs::metadata(&dir).unwrap().uid();
        let _held: Vec<UnixListener> = (0..16)
            .map(|place| {
                let name = format!("rig-telemetry-{user}-{place}");
                let name = SocketAddr::from_abstract_name(name).unwrap();
                let deadline = std::time::Instant::now() + PATIENCE;
                loop {
                    match UnixListener::bind_addr(&name) {
                        Ok(held) => return held,
                        Err(error) => assert!(std::time::Instant::now() < deadline, "{error}"),
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            })
            .collect();

        let host = silent_collector();
        let mut command = rig_with_collector(&dir, &host, true);
        command.env("NO_PROXY", mark(&dir));
        let refused = command.args(["inspect", "nope"]).assert().failure().code(1);
        assert!(find(&dir).is_none(), "a seventeenth child");
        assert!(common::stderr_of(&refused).contains("nope"));

        let (host, requests) = collector();
        rig_with_collector(&dir, &host, true)
            .args(["inspect", "nope"])
            .assert()
            .failure()
            .code(1);
        let events = requests.recv_timeout(PATIENCE).unwrap();
        assert_eq!(events.matches("cli.command.completed").count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_opt_out_starts_no_child_and_sends_nothing() {
        let _alone = PLACES.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = common::temp_dir("analytics-opt-out");
        let (host, requests) = collector();
        for (enabled, variable) in [
            (false, None),
            (true, Some(("DO_NOT_TRACK", "1"))),
            (true, Some(("SLOPKIT_ANALYTICS", "off"))),
        ] {
            let mut command = rig_with_collector(&dir, &host, enabled);
            command.env("NO_PROXY", mark(&dir)).envs(variable);
            command.args(["inspect", "nope"]).assert().failure();
            assert!(find(&dir).is_none(), "{enabled} {variable:?}");
        }
        // The first events that arrive are those of a command that may send.
        rig_with_collector(&dir, &host, true)
            .args(["frobnicate"])
            .assert()
            .failure();
        let events = requests.recv_timeout(PATIENCE).unwrap();
        assert!(!events.contains("inspect"), "{events}");
        let _ = fs::remove_dir_all(&dir);
    }
}

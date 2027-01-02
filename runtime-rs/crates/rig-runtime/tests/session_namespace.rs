//! The session sandbox against the real bwrap and the built `rig-runtime` as
//! its helper: no capability, a PID namespace per session that every entry
//! shares and that outlives one entry, and nothing of the runtime or another
//! session in view. Skips on a host without bwrap, bash and coreutils.

use std::path::Path;
use std::process::Command;

use rig_runtime_core::bwrap::{bwrap_enter_args, resolve_bwrap, sandbox_command, BwrapOpts};
use rig_runtime_core::session_ns;
use rig_runtime_core::session_services::{
    session_has_agent_process, start_session_services, stop_session_services, StartServicesOpts,
};

fn store_path(marker: &str, relative: &str) -> Option<String> {
    for entry in std::fs::read_dir("/nix/store").ok()?.flatten() {
        if !entry.file_name().to_string_lossy().contains(marker) {
            continue;
        }
        let candidate = entry.path().join(relative);
        if candidate.exists() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

/// A session root with bash and coreutils on `/bin`, and a home and workdir
/// under `<data>/sessions/<id>/`.
struct Fixture {
    _dir: tempfile::TempDir,
    root: String,
    path: String,
    data: std::path::PathBuf,
}

fn fixture() -> Option<Fixture> {
    let bash = store_path("-bash-", "bin/bash")?;
    let coreutils = store_path("-coreutils-", "bin/stty")?;
    let coreutils = Path::new(&coreutils)
        .parent()?
        .to_string_lossy()
        .into_owned();
    let bwrap = resolve_bwrap().ok()?;
    let works = Command::new(&bwrap)
        .args(["--ro-bind", "/", "/", &bash, "-c", "true"])
        .output()
        .ok()?
        .status
        .success();
    if !works {
        return None;
    }
    let dir = tempfile::tempdir().ok()?;
    let root = dir.path().join("root");
    for path in [
        "home/agent",
        "nix/store",
        "tmp",
        "dev",
        "proc",
        "etc",
        "bin",
    ] {
        std::fs::create_dir_all(root.join(path)).ok()?;
    }
    for path in ["etc/resolv.conf", "etc/hosts"] {
        std::fs::write(root.join(path), "").ok()?;
    }
    std::os::unix::fs::symlink(&bash, root.join("bin/bash")).ok()?;
    Some(Fixture {
        data: dir.path().join("data"),
        root: root.to_string_lossy().into_owned(),
        path: format!("{coreutils}:/bin"),
        _dir: dir,
    })
}

impl Fixture {
    fn run(&self, session: &str, script: &str) -> (i32, String, String) {
        self.run_as(session, script, false)
    }

    /// `service`: a PID namespace of its own under the session's, as a
    /// service gets, so its bwrap stays in view as that namespace's PID 1.
    fn run_as(&self, session: &str, script: &str, service: bool) -> (i32, String, String) {
        let session_dir = self.data.join("sessions").join(session);
        let home = session_dir.join("home");
        let workdir = session_dir.join("workdir");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();
        // Under a root runtime the session has a uid of its own.
        for dir in [&home, &workdir] {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        }
        let argv = bwrap_enter_args(&BwrapOpts {
            root_store_path: self.root.clone(),
            home_dir: home.to_string_lossy().into_owned(),
            workdir_host_path: workdir.to_string_lossy().into_owned(),
            command: vec!["/bin/bash".into(), "-c".into(), script.into()],
            env: vec![("PATH".into(), self.path.clone())],
            session_id: Some(session.to_string()),
            unshare_pid: service,
            new_session: true,
            ..Default::default()
        })
        .expect("argv");
        let out = sandbox_command(&argv)
            .expect("command")
            // What a spawn site would leak if the helper did not clear it.
            .env("RIG_RUNTIME_TOKEN", "the-administrative-secret")
            .output()
            .expect("run");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

#[test]
fn a_session_shares_one_pid_namespace_and_sees_nothing_else() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));

    // No capability and no way to gain one, PID 1 is the holder, only the
    // session's processes are in view, and none carries the runtime's token.
    let (code, out, err) = fx.run(
        "a",
        r#"while read -r k v; do case $k in CapPrm:|CapEff:|NoNewPrivs:) echo "$k $v";; esac; done < /proc/self/status
           tr '\0' ' ' < /proc/1/cmdline; echo
           n=0; for p in /proc/[0-9]*; do n=$((n+1)); done; echo $n
           t=0; for f in /proc/[0-9]*/environ; do
             while IFS= read -r -d '' l; do [[ $l == RIG_RUNTIME_TOKEN* ]] && t=$((t+1)); done < "$f" 2>/dev/null
           done; echo $t
           nohup sleep 600 >/dev/null 2>&1 </dev/null & echo bg=$!"#,
    );
    assert_eq!(code, 0, "{out}{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "CapPrm: 0000000000000000", "{out}");
    assert_eq!(lines[1], "CapEff: 0000000000000000", "{out}");
    assert_eq!(lines[2], "NoNewPrivs: 1", "{out}");
    assert!(lines[3].contains("bwrap"), "PID 1 is the holder: {out}");
    assert!(
        lines[4].parse::<usize>().unwrap() <= 5,
        "only the session's processes: {out}"
    );
    assert_eq!(lines[5], "0", "no runtime token in view: {out}");
    let bg = lines[6].strip_prefix("bg=").expect("bg pid").to_string();
    assert!(session_ns::has_session_namespace("a"));

    // The background process outlived its entry and the next one sees it.
    let (code, out, err) = fx.run(
        "a",
        &format!("kill -0 {bg} && tr '\\0' ' ' < /proc/{bg}/cmdline"),
    );
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.starts_with("sleep"), "{out}");

    // Another session does not.
    let (code, out, _) = fx.run("b", &format!("kill -0 {bg} 2>/dev/null && echo seen; true"));
    assert_eq!(code, 0);
    assert!(!out.contains("seen"), "{out}");

    // Stopping the session ends everything in its namespace.
    session_ns::stop_session_namespace("a");
    assert!(!session_ns::has_session_namespace("a"));
    let (_, out, _) = fx.run(
        "a",
        "for p in /proc/[0-9]*; do tr '\\0' ' ' < $p/cmdline; echo; done 2>/dev/null",
    );
    assert!(
        !out.contains("sleep 600"),
        "the old namespace's processes are gone: {out}"
    );
    session_ns::stop_session_namespace("a");
    session_ns::stop_session_namespace("b");
}

/// The processes of this host in the PID namespace `ns` (`pid:[…]`).
fn processes_in(ns: &str) -> usize {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter(|entry| {
            std::fs::read_link(entry.path().join("ns/pid"))
                .is_ok_and(|link| link.to_string_lossy() == ns)
        })
        .count()
}

/// An MCP server a harness left behind may ignore both the end of its stdin
/// and SIGTERM. A process that exits by itself gets the grace period.
#[test]
fn a_stopped_session_leaves_no_process_behind() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));
    let (code, out, err) = fx.run(
        "stubborn",
        r#"trap '' TERM HUP
           nohup sleep 600 >/dev/null 2>&1 </dev/null &
           readlink /proc/self/ns/pid"#,
    );
    assert_eq!(code, 0, "{out}{err}");
    let ns = out.trim();
    assert!(processes_in(ns) > 0, "the background process runs in {ns}");

    session_ns::stop_session_namespace_within("stubborn", std::time::Duration::from_secs(2));
    assert!(processes_in(ns) > 0, "it has the grace period");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while processes_in(ns) > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(processes_in(ns), 0, "nothing outlives the session in {ns}");
}

/// A shell or a terminal has no work to finish: it ends with the session, not
/// after the grace period.
#[test]
fn a_foreground_process_ends_with_the_session() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));
    let started = std::time::Instant::now();
    std::thread::scope(|scope| {
        let shell = scope.spawn(|| fx.run("fg", "echo up; sleep 60; echo late"));
        while !session_ns::has_session_namespace("fg") {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        session_ns::stop_session_namespace("fg");
        let (_, out, err) = shell.join().unwrap();
        assert_eq!(out.trim(), "up", "{err}");
    });
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

/// The runtime may exit or crash without a stop: the hold sees its pipe close
/// and ends what is left, from inside.
#[test]
fn the_hold_kills_what_outlives_the_runtime() {
    let Some(_fx) = fixture() else { return };
    let bash = store_path("-bash-", "bin/bash").unwrap();
    let sleep = store_path("-coreutils-", "bin/sleep").unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_rig-runtime"));
    let helper = exe.to_string_lossy().into_owned();
    let mut argv = session_ns::holder_argv(&helper, &resolve_bwrap().unwrap(), exe, None, false);
    // The hold's own command, behind a shell that leaves a process behind.
    let hold = argv.split_off(argv.iter().rposition(|arg| arg == "/rig-hold").unwrap());
    let script = format!(
        "trap '' TERM HUP; ({sleep} 600 </dev/null >/dev/null 2>&1 &); exec {} 1500",
        hold.join(" ")
    );
    argv.extend([bash, "-c".into(), script]);
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    std::io::BufRead::read_line(&mut stderr, &mut line).unwrap();
    assert!(line.contains("holding"), "{line}");

    drop(child.stdin.take());
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert!(
        child.try_wait().unwrap().is_none(),
        "the process left behind has the grace period"
    );
    // bwrap's init exits once nothing is left in the namespace.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline, "it was not killed");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Counts environ entries naming the runtime token across every readable
/// `/proc/*/environ`, and prints PID 1's command.
const TOKEN_PROBE: &str = r#"[[ $(tr '\0' ' ' < /proc/1/cmdline) == *bwrap* ]] && echo pid1-bwrap
    t=0; for f in /proc/[0-9]*/environ; do
      while IFS= read -r -d '' l; do [[ $l == *RIG_RUNTIME_TOKEN* ]] && t=$((t+1)); done < "$f" 2>/dev/null
    done; echo $t"#;

#[test]
fn a_service_sees_no_runtime_secret_in_any_environ() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));
    for service in [false, true] {
        let (code, out, err) = fx.run_as("svc", TOKEN_PROBE, service);
        assert_eq!(code, 0, "{out}{err}");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "pid1-bwrap", "PID 1 is a bwrap: {out}");
        assert_eq!(lines[1], "0", "service={service}: {out}");
    }
    session_ns::stop_session_namespace("svc");
}

#[test]
fn sessions_do_not_share_an_ipc_namespace() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));
    let ipc = |session: &str, script: &str| {
        let (code, out, err) = fx.run(session, script);
        assert_eq!(code, 0, "{out}{err}");
        out.trim().to_string()
    };
    let runtime = std::fs::read_link("/proc/self/ns/ipc")
        .unwrap()
        .to_string_lossy()
        .into_owned();
    // A background process keeps session a's namespace alive, so no later
    // namespace can reuse its inode number while b is looked at.
    let a1 = ipc(
        "ipc-a",
        "nohup sleep 30 >/dev/null 2>&1 </dev/null & readlink /proc/self/ns/ipc",
    );
    let a2 = ipc("ipc-a", "readlink /proc/self/ns/ipc");
    let b = ipc("ipc-b", "readlink /proc/self/ns/ipc");
    assert!(a1.starts_with("ipc:["), "{a1}");
    assert_ne!(a1, runtime, "not the runtime's");
    assert_ne!(b, runtime, "not the runtime's");
    if session_ns::runtime_is_root() {
        // A root helper joins the holder's: one per session, none shared.
        assert_eq!(a1, a2);
        assert_ne!(a1, b, "not another session's");
    } else {
        // Each process has its own; the background one still holds a's. The
        // one `a2` ran in is gone, so b's may have its inode number.
        let held = ipc("ipc-a", "for p in /proc/[0-9]*; do [[ $(tr '\\0' ' ' < $p/cmdline) == sleep* ]] && readlink $p/ns/ipc; done; true");
        assert_ne!(held, b, "not another session's");
        assert_eq!(held, a1);
    }
    session_ns::stop_session_namespace("ipc-a");
    session_ns::stop_session_namespace("ipc-b");
}

/// bwrap does not close the namespace descriptors it was given to join. The
/// command inherits them, but they are the session's own namespaces (and the
/// user namespace that owns its PID namespace), which it holds no capability
/// in, so `setns` with them fails; the IPC one is closed before bwrap runs.
#[test]
fn the_inherited_descriptors_are_only_the_sessions_own_namespaces() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));
    let (code, out, err) = fx.run(
        "fds",
        r#"echo "self $(readlink /proc/self/ns/user) $(readlink /proc/self/ns/pid)"
           for f in /proc/self/fd/*; do l=$(readlink "$f"); case $l in user:*|pid:*|ipc:*|mnt:*|net:*|uts:*|cgroup:*|time:*) echo "fd $l";; esac; done"#,
    );
    assert_eq!(code, 0, "{out}{err}");
    let mut lines = out.lines();
    let own: Vec<&str> = lines
        .next()
        .and_then(|l| l.strip_prefix("self "))
        .expect("self line")
        .split(' ')
        .collect();
    let fds: Vec<&str> = lines.filter_map(|l| l.strip_prefix("fd ")).collect();
    for fd in &fds {
        assert!(
            fd.starts_with("user:[") || fd.starts_with("pid:["),
            "only user and PID namespaces: {out}"
        );
        if fd.starts_with("pid:[") {
            assert_eq!(*fd, own[1], "the session's own PID namespace: {out}");
        }
    }
    assert!(!fds.iter().any(|fd| fd.starts_with("ipc:[")), "{out}");
    session_ns::stop_session_namespace("fds");
}

/// Entries that arrive together at a session that has no holder yet start one
/// and share it; sessions that start together each get their own.
#[test]
fn entries_at_the_same_time_share_one_holder_per_session() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));
    let sessions = ["together-a", "together-b", "together-c"];
    let mut seen: Vec<(&str, String)> = std::thread::scope(|scope| {
        let entries: Vec<_> = (0..12)
            .map(|i| {
                let (fx, session) = (&fx, sessions[i % sessions.len()]);
                scope.spawn(move || {
                    let (code, out, err) = fx.run(session, "readlink /proc/self/ns/pid");
                    assert_eq!(code, 0, "{out}{err}");
                    (session, out)
                })
            })
            .collect();
        entries.into_iter().map(|e| e.join().unwrap()).collect()
    });
    for session in sessions {
        session_ns::stop_session_namespace(session);
        assert!(!session_ns::has_session_namespace(session));
    }
    seen.sort();
    seen.dedup();
    let names: Vec<&str> = seen.iter().map(|(session, _)| *session).collect();
    assert_eq!(names, sessions, "one namespace per session: {seen:?}");
    seen.sort_by(|a, b| a.1.cmp(&b.1));
    seen.dedup_by(|a, b| a.1 == b.1);
    assert_eq!(seen.len(), sessions.len(), "none shared: {seen:?}");
}

/// A session whose only service runs `script`, and its home.
fn session_with_service(
    fx: &Fixture,
    id: &str,
    script: &str,
) -> (rig_runtime_core::session::SessionRecord, std::path::PathBuf) {
    let dir = fx.data.join("sessions").join(id);
    let (home, workdir) = (dir.join("home"), dir.join("workdir"));
    for dir in [&home, &workdir] {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    }
    let services = serde_json::json!({"services": {"harness": {
        "command": ["/bin/bash", "-c", script],
        "env": {"PATH": fx.path},
    }}});
    std::fs::write(home.join("services.json"), services.to_string()).unwrap();
    let mut session = rig_runtime_core::session::SessionRecord::new(
        id.into(),
        None,
        "agent".into(),
        "nix".into(),
        "2027-01-02T00:00:00Z".into(),
    );
    session.fs = serde_json::from_value(serde_json::json!({
        "homeDir": home,
        "workdirHostPath": workdir,
        "rootStorePath": fx.root,
    }))
    .unwrap();
    (session, home)
}

async fn start(session: &rig_runtime_core::session::SessionRecord) {
    let opts = StartServicesOpts {
        env: Default::default(),
        acp_handshake_timeout_ms: None,
        logs: None,
    };
    start_session_services(session, opts).await.expect("start");
}

/// The host's PIDs of the commands that sleep for `seconds`: each test has a
/// number of its own.
fn sleepers(seconds: &str) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter(|entry| {
            std::fs::read(entry.path().join("cmdline")).is_ok_and(|line| {
                let mut args = line.split(|byte| *byte == 0);
                args.next().is_some_and(|name| name.ends_with(b"sleep"))
                    && args.next() == Some(seconds.as_bytes())
            })
        })
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}

async fn until(what: &str, holds: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !holds() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// The children of this process that run a service: its outer bwrap.
fn outer_bwraps(session: &str) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let parent = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
            let line = std::fs::read(entry.path().join("cmdline")).ok()?;
            let line = String::from_utf8_lossy(&line).into_owned();
            (parent == std::process::id().to_string()
                && line.contains(&format!("/sessions/{session}/"))
                && line.contains("--unshare-pid"))
            .then(|| entry.file_name().to_str()?.parse().ok())?
        })
        .collect()
}

/// The kernel ends a `--die-with-parent` process when the thread that started
/// it exits, and the runtime starts services from pool threads. Only bwrap's
/// outer part would end: the session's agent works on, out of reach, and the
/// next message starts a second one.
#[test]
fn a_service_outlives_the_thread_that_started_it() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));
    let (session, _) = session_with_service(&fx, "thread", "sleep 86401");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let starter = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                starter.block_on(async {
                    start(&session).await;
                    until("the service runs", || sleepers("86401").len() == 1).await;
                });
                // Its pumps and its waiter end with it, as the service must not.
                starter.shutdown_background();
            })
            .join()
            .unwrap();
    });
    runtime.block_on(async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !is_zombie(outer_bwraps("thread")[0]),
            "the runtime still has the service in hand"
        );
        stop_session_services(&session).await;
        until("it ends when told to", || sleepers("86401").is_empty()).await;
    });
    session_ns::stop_session_namespace("thread");
}

fn is_zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| Some(stat.rsplit_once(')')?.1.trim_start().starts_with('Z')))
        .unwrap_or(true)
}

/// The session's namespace stays (a resume, a replaced service), so nothing
/// but the stop itself ends the service. bwrap neither passes SIGTERM on nor
/// ends with its command while the command left something behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_service_hears_it_and_ends_with_everything_it_started() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));
    let (session, home) = session_with_service(
        &fx,
        "told",
        "trap 'echo told > /home/agent/told; exit 0' TERM; sleep 86402 & wait",
    );
    start(&session).await;
    until("the service runs", || sleepers("86402").len() == 1).await;

    stop_session_services(&session).await;
    until("the service ends", || sleepers("86402").is_empty()).await;
    assert_eq!(
        std::fs::read_to_string(home.join("told")).unwrap().trim(),
        "told"
    );
    assert!(session_ns::has_session_namespace("told"));
    until("its bwrap ends too", || outer_bwraps("told").is_empty()).await;
    session_ns::stop_session_namespace("told");
}

/// Whatever ended the part the runtime sees, two agents must never work on one
/// conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_ends_what_is_left_of_the_last_one() {
    let Some(fx) = fixture() else { return };
    session_ns::enable_helper_at(env!("CARGO_BIN_EXE_rig-runtime"));
    let (session, _) = session_with_service(&fx, "again", "trap '' TERM; sleep 86403 & wait");
    start(&session).await;
    until("the service runs", || sleepers("86403").len() == 1).await;
    let first = sleepers("86403")[0];
    let outer = outer_bwraps("again")[0];
    assert!(Command::new("kill")
        .args(["-9", &outer.to_string()])
        .status()
        .unwrap()
        .success());
    until("the runtime notices", || {
        !session_has_agent_process("again")
    })
    .await;
    assert_eq!(sleepers("86403"), [first], "the agent itself lives on");

    start(&session).await;
    until("the next one runs", || {
        sleepers("86403").iter().any(|pid| *pid != first)
    })
    .await;
    assert_eq!(sleepers("86403").len(), 1, "and it is the only one");
    stop_session_services(&session).await;
    session_ns::stop_session_namespace_within("again", std::time::Duration::ZERO);
}

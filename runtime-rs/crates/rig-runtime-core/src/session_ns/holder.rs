use std::collections::HashMap;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use rig_core::core::error::RigError;

use crate::log::runtime_log;

use super::{helper, runtime_is_root, Identity, NetRef, NsRef, END_GRACE, HELPER_ARG, HOLD_READY};

// ---------------------------------------------------------------------------
// Holders

struct Holder {
    child: std::process::Child,
    /// The pipe the hold reads; dropping it ends the namespace.
    lifeline: Option<std::process::ChildStdin>,
    ns: NsRef,
    identity: Option<Identity>,
    /// What connects the session's network namespace to the outside.
    link: Option<crate::session_net::Link>,
}

impl Holder {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
            && ns_inode(self.ns.pid, "user") == Some(self.ns.user_ino)
            && ns_inode(self.ns.pid, "pid") == Some(self.ns.pid_ino)
            && ns_inode(self.ns.pid, "ipc") == Some(self.ns.ipc_ino)
            && (self.ns.net_ino == 0 || ns_inode(self.ns.pid, "net") == Some(self.ns.net_ino))
    }

    /// Ends the hold. The namespace lasts until its last process has exited.
    fn end(mut self) -> NsRef {
        drop(self.link.take());
        drop(self.lifeline.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.ns
    }
}

/// Whether `ns.pid` is still the init of that namespace, and no zombie (whose
/// IPC namespace is gone).
fn init_alive(ns: &NsRef) -> bool {
    ns_inode(ns.pid, "user") == Some(ns.user_ino)
        && ns_inode(ns.pid, "pid") == Some(ns.pid_ino)
        && ns_inode(ns.pid, "ipc") == Some(ns.ipc_ino)
}

/// End `holder` and, after `grace`, SIGKILL its namespace's init. The kernel
/// then kills every process in it, also one that ignores SIGTERM and the end
/// of its stdin. The hold does the same
/// ([`reap_namespace`](super::helper::reap_namespace)) for a runtime that
/// exits; this does not depend on a process the session could kill.
fn end_within(holder: Holder, grace: std::time::Duration) {
    let ns = holder.end();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + grace;
        while init_alive(&ns) {
            if std::time::Instant::now() >= deadline {
                crate::session_processes::sigkill(ns.pid);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
}

/// One session's holder. A start, a stop and everything that asks for the
/// holder take turns on it, so a session never gets two, and whoever asks
/// during a start waits for it.
type Slot = Arc<Mutex<Option<Holder>>>;

/// Every session's slot. This lock is held to look a slot up and never while
/// a holder starts, which takes a tenth of a second and can take ten: a slow
/// start holds up its own session only.
fn slots() -> &'static Mutex<HashMap<String, Slot>> {
    static SLOTS: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    SLOTS.get_or_init(Default::default)
}

/// `run` with the session's holder and nobody else at it, adding a slot when
/// the session has none.
fn with_new_slot<T>(session_id: &str, run: impl FnOnce(&mut Option<Holder>) -> T) -> T {
    let slot = slots()
        .lock()
        .expect("session holders")
        .entry(session_id.to_string())
        .or_default()
        .clone();
    in_slot(session_id, slot, run)
}

/// `run` with the session's holder and nobody else at it. `None` when the
/// session has none and none is starting.
fn with_slot<T>(session_id: &str, run: impl FnOnce(&mut Option<Holder>) -> T) -> Option<T> {
    let slot = slots()
        .lock()
        .expect("session holders")
        .get(session_id)
        .cloned()?;
    Some(in_slot(session_id, slot, run))
}

fn in_slot<T>(session_id: &str, slot: Slot, run: impl FnOnce(&mut Option<Holder>) -> T) -> T {
    let (result, empty) = {
        let mut holder = match slot.try_lock() {
            Ok(holder) => holder,
            Err(_) => off_the_workers(|| slot.lock().expect("session holder")),
        };
        let result = run(&mut holder);
        (result, holder.is_none())
    };
    if empty {
        // Only a slot that nobody else has in hand goes: another start would
        // put its holder where no one finds it.
        let mut slots = slots().lock().expect("session holders");
        if Arc::strong_count(&slot) == 2 {
            slots.remove(session_id);
        }
    }
    result
}

/// Run something that blocks. On a worker of the async runtime, the worker's
/// other tasks move to another thread first: with few CPUs, a few sessions
/// starting at once would stop every request otherwise.
fn off_the_workers<T>(run: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(run)
        }
        _ => run(),
    }
}

fn ns_inode(pid: u32, kind: &str) -> Option<u64> {
    std::fs::metadata(format!("/proc/{pid}/ns/{kind}"))
        .ok()
        .map(|meta| meta.ino())
}

/// Whether `bwrap` can join a held namespace (`--userns`, `--pidns`; 0.8+).
fn bwrap_can_join(bwrap: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(known) = cache.lock().expect("bwrap join cache").get(bwrap) {
        return *known;
    }
    let help = std::process::Command::new(bwrap)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    let ok = help.contains("--userns ") && help.contains("--pidns ");
    if !ok {
        runtime_log(format!(
            "{bwrap} cannot join a namespace (--userns/--pidns): every session process gets its own PID namespace"
        ));
    }
    cache
        .lock()
        .expect("bwrap join cache")
        .insert(bwrap.to_string(), ok);
    ok
}

/// True when the ELF file at `path` names an interpreter (dynamically linked).
fn is_dynamic(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return true;
    };
    let mut head = vec![0u8; 64];
    if file.read_exact(&mut head).is_err() || &head[..4] != b"\x7fELF" || head[4] != 2 {
        return true;
    }
    let u16_at = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let phoff = u64::from_le_bytes(head[0x20..0x28].try_into().unwrap()) as usize;
    let phentsize = u16_at(&head, 0x36);
    let phnum = u16_at(&head, 0x38);
    let mut table = vec![0u8; phentsize * phnum];
    use std::io::Seek as _;
    if file.seek(std::io::SeekFrom::Start(phoff as u64)).is_err()
        || file.read_exact(&mut table).is_err()
    {
        return true;
    }
    (0..phnum).any(|i| {
        let o = i * phentsize;
        u32::from_le_bytes(table[o..o + 4].try_into().unwrap()) == 3 // PT_INTERP
    })
}

/// The argv of a session's holder.
pub fn holder_argv(
    helper: &str,
    bwrap: &str,
    exe: &Path,
    identity: Option<Identity>,
    own_net: bool,
) -> Vec<String> {
    let mut argv = helper_prefix(helper, identity, None, None);
    argv.push(bwrap.to_string());
    if own_net {
        // The session's own network: loopback only until the runtime links
        // it to the outside (`session_net`).
        argv.push("--unshare-net".to_string());
    }
    for flag in [
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        // Not `--die-with-parent`: its PDEATHSIG fires when the spawning
        // *thread* exits, and the runtime spawns from pool threads. The
        // lifeline pipe closes when the runtime dies, which ends the hold.
        "--new-session",
        "--cap-drop",
        "ALL",
        "--info-fd",
        "1",
    ] {
        argv.push(flag.to_string());
    }
    if is_dynamic(exe) {
        // A development build links its loader and libc from the host.
        for dir in ["/nix/store", "/lib", "/lib64", "/usr/lib", "/usr/lib64"] {
            argv.extend(["--ro-bind-try".into(), dir.into(), dir.into()]);
        }
    }
    let exe = exe.to_string_lossy().into_owned();
    argv.extend([
        // bwrap closes the info fd (stdout) before the hold starts, and Rust's
        // startup reopens a closed standard fd on /dev/null or aborts.
        "--dev".into(),
        "/dev".into(),
        // Only the namespace's own processes, for `reap_namespace`.
        "--proc".into(),
        "/proc".into(),
        "--ro-bind".into(),
        exe,
        "/rig-hold".into(),
        "/rig-hold".into(),
        HELPER_ARG.into(),
        "hold".into(),
    ]);
    argv
}

fn helper_prefix(
    helper: &str,
    identity: Option<Identity>,
    ns: Option<NsRef>,
    net: Option<NetRef>,
) -> Vec<String> {
    let mut argv = vec![
        helper.to_string(),
        HELPER_ARG.to_string(),
        "enter".to_string(),
    ];
    if let Some(id) = identity {
        argv.extend([
            "--uid".into(),
            id.uid.to_string(),
            "--gid".into(),
            id.gid.to_string(),
        ]);
    }
    if let Some(ns) = ns {
        argv.extend(["--ns".into(), ns.arg()]);
    }
    if let Some(net) = net {
        argv.extend(["--net".into(), net.arg()]);
    }
    argv.push("--".to_string());
    argv
}

fn spawn_holder(
    session_id: &str,
    helper: &str,
    bwrap: &str,
    identity: Option<Identity>,
) -> Result<Holder, RigError> {
    // The helper is the hold too: `/proc/self/exe` resolves to the runtime.
    let exe = std::fs::canonicalize(helper)
        .map_err(|e| RigError::new(format!("cannot resolve the runtime binary: {e}")))?;
    let own_net = crate::session_net::enabled();
    let argv = holder_argv(helper, bwrap, &exe, identity, own_net);
    let mut child = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .current_dir("/")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| RigError::new(format!("cannot start the session namespace: {e}")))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    // `--info-fd` writes one JSON object; the hold keeps the pipe open after.
    let mut info = Vec::new();
    let mut byte = [0u8; 1];
    let mut depth = 0i32;
    while let Ok(1) = stdout.read(&mut byte) {
        info.push(byte[0]);
        match byte[0] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    drop(stdout);
    let pid = serde_json::from_slice::<serde_json::Value>(&info)
        .ok()
        .and_then(|v| v.get("child-pid").and_then(|p| p.as_u64()))
        .and_then(|p| u32::try_from(p).ok());
    let Some(pid) = pid else {
        let _ = child.kill();
        let _ = child.wait();
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        return Err(RigError::new(format!(
            "the session namespace did not start: {}{}",
            stderr.trim(),
            crate::bwrap::format_bwrap_spawn_hint(&stderr)
        )));
    };
    // bwrap's init enters a second, nested user namespace (the one that maps
    // the sandbox uid) after it reports its PID: the namespaces are final only
    // once the hold runs, which it says on stderr.
    let mut stderr = String::new();
    let mut ready = false;
    if let Some(pipe) = child.stderr.take() {
        let mut lines = std::io::BufReader::new(pipe);
        loop {
            let mut line = String::new();
            match std::io::BufRead::read_line(&mut lines, &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.trim_end() == HOLD_READY => {
                    ready = true;
                    break;
                }
                Ok(_) => stderr.push_str(&line),
            }
        }
    }
    if !ready {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RigError::new(format!(
            "the session namespace did not start: {}",
            stderr.trim()
        )));
    }
    let (Some(user_ino), Some(pid_ino), Some(ipc_ino), Some(net_ino)) = (
        ns_inode(pid, "user"),
        ns_inode(pid, "pid"),
        ns_inode(pid, "ipc"),
        ns_inode(pid, "net"),
    ) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RigError::new("the session namespace exited at once"));
    };
    let ns = NsRef {
        pid,
        user_ino,
        pid_ino,
        ipc_ino,
        net_ino: if own_net { net_ino } else { 0 },
    };
    let link = match ns.net_only() {
        Some(net) => match crate::session_net::Link::attach(net, identity, session_id) {
            Ok(link) => Some(link),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        },
        None => None,
    };
    let lifeline = child.stdin.take();
    Ok(Holder {
        child,
        lifeline,
        ns,
        identity,
        link,
    })
}

/// The session's namespaces, starting its holder when it has none. `None` when
/// processes cannot join one here (no helper, an old bwrap, or a failed start,
/// which is logged): they then get their own PID namespace each. A root
/// runtime errs instead: its sessions never run outside their namespaces,
/// whose network is theirs alone.
pub fn session_namespace(
    session_id: &str,
    bwrap: &str,
    identity: Option<Identity>,
) -> Result<Option<NsRef>, RigError> {
    let required = crate::session_net::enabled();
    let Some(helper) = helper() else {
        if required {
            return Err(RigError::new("a root runtime has no sandbox helper"));
        }
        return Ok(None);
    };
    if !bwrap_can_join(bwrap) {
        if required {
            return Err(RigError::new(
                "this bwrap cannot join a session's namespaces (--userns/--pidns), which a root runtime needs",
            ));
        }
        return Ok(None);
    }
    with_new_slot(session_id, |slot| {
        if let Some(holder) = slot {
            if holder.alive() && holder.identity == identity {
                return Ok(Some(holder.ns));
            }
        }
        if let Some(stale) = slot.take() {
            end_within(stale, END_GRACE);
        }
        match off_the_workers(|| spawn_holder(session_id, &helper, bwrap, identity)) {
            Ok(holder) => {
                let ns = holder.ns;
                *slot = Some(holder);
                Ok(Some(ns))
            }
            Err(err) if required => Err(err),
            Err(err) => {
                runtime_log(format!("session {session_id}: {}", err.message));
                Ok(None)
            }
        }
    })
}

/// The network namespace of `session_id`'s live holder, if it has one of its
/// own. The runtime connects into it ([`crate::session_net::connect`]).
pub fn session_net(session_id: &str) -> Option<NetRef> {
    session_net_owner(session_id).map(|(net, _)| net)
}

/// [`session_net`], with the user the session's holder runs as: the owner of
/// its network, as whom `pasta` and the firewall loader run.
pub fn session_net_owner(session_id: &str) -> Option<(NetRef, Option<Identity>)> {
    with_slot(session_id, |slot| {
        let holder = slot.as_mut()?;
        let net = holder.alive().then(|| holder.ns.net_only()).flatten()?;
        Some((net, holder.identity))
    })
    .flatten()
}

/// End the session's namespace: every process still in it after a grace
/// period is killed.
pub fn stop_session_namespace(session_id: &str) {
    stop_session_namespace_within(session_id, END_GRACE);
}

/// [`stop_session_namespace`] with a grace period of its own.
pub fn stop_session_namespace_within(session_id: &str, grace: std::time::Duration) {
    // The next start grants them again (`session_net::grant_session_rules`).
    crate::session_net::forget_session_rules(session_id);
    if let Some(holder) = with_slot(session_id, Option::take).flatten() {
        end_within(holder, grace);
    }
}

/// Whether the session has a live holder (tests, diagnostics).
pub fn has_session_namespace(session_id: &str) -> bool {
    with_slot(session_id, |slot| slot.as_mut().is_some_and(Holder::alive)).unwrap_or(false)
}

/// Prefix `bwrap_argv` with the helper: drop to `identity`, join `ns`.
/// Without a helper the argv is returned unchanged.
/// Refused when there is an identity to drop to and no helper to drop: a root
/// runtime never starts bwrap as root.
pub fn wrap(
    bwrap_argv: Vec<String>,
    identity: Option<Identity>,
    ns: Option<NsRef>,
) -> Result<Vec<String>, RigError> {
    wrap_net(bwrap_argv, identity, ns, None)
}

/// [`wrap`], joining the network namespace `net` only (a process that must
/// reach the session's network without seeing its processes).
pub fn wrap_net(
    bwrap_argv: Vec<String>,
    identity: Option<Identity>,
    ns: Option<NsRef>,
    net: Option<NetRef>,
) -> Result<Vec<String>, RigError> {
    let Some(helper) = helper() else {
        if identity.is_some() || runtime_is_root() {
            return Err(RigError::new(
                "a root runtime starts session processes only through its sandbox helper, and it has none",
            ));
        }
        return Ok(bwrap_argv);
    };
    if identity.is_none() && ns.is_none() && net.is_none() {
        return Ok(bwrap_argv);
    }
    let mut argv = helper_prefix(&helper, identity, ns, net);
    argv.extend(bwrap_argv);
    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_holder_binds_only_the_runtime_binary_when_it_is_static() {
        let dir = tempfile::tempdir().unwrap();
        // A minimal static ELF64 header: no program headers, so no PT_INTERP.
        let mut elf = vec![0u8; 64];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        let exe = dir.path().join("rig-runtime");
        std::fs::write(&exe, &elf).unwrap();
        assert!(!is_dynamic(&exe));
        let argv = holder_argv(
            "/proc/self/exe",
            "/bin/bwrap",
            &exe,
            Some(Identity { uid: 7, gid: 8 }),
            false,
        );
        let joined = argv.join(" ");
        assert!(
            joined.starts_with("/proc/self/exe __rig-sandbox enter --uid 7 --gid 8 -- /bin/bwrap --unshare-user --unshare-pid --unshare-ipc --new-session --cap-drop ALL --info-fd 1 "),
            "{joined}"
        );
        assert!(!joined.contains("/nix/store"), "{joined}");
        assert!(joined.ends_with(&format!(
            "--dev /dev --proc /proc --ro-bind {} /rig-hold /rig-hold __rig-sandbox hold",
            exe.display()
        )));
        let own = holder_argv("/proc/self/exe", "/bin/bwrap", &exe, None, true).join(" ");
        assert!(
            own.contains("/bin/bwrap --unshare-net --unshare-user"),
            "{own}"
        );
        // A privileged process joins the network only.
        let net = NetRef { pid: 5, ino: 6 };
        let prefix = helper_prefix("/h", Some(Identity { uid: 7, gid: 8 }), None, Some(net));
        assert_eq!(
            prefix.join(" "),
            "/h __rig-sandbox enter --uid 7 --gid 8 --net 5:6 --"
        );
        // The test binary itself is dynamic on every dev host.
        assert!(is_dynamic(
            &std::fs::canonicalize("/proc/self/exe").unwrap()
        ));
    }

    /// A holder of a process that is no namespace: enough for whoever starts,
    /// finds and ends one.
    fn stand_in_holder() -> Holder {
        let mut child = std::process::Command::new("sleep")
            .arg("600")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("sleep");
        let pid = child.id();
        let ino = |kind| ns_inode(pid, kind).expect("namespace");
        Holder {
            lifeline: child.stdin.take(),
            ns: NsRef {
                pid,
                user_ino: ino("user"),
                pid_ino: ino("pid"),
                ipc_ino: ino("ipc"),
                net_ino: ino("net"),
            },
            child,
            identity: None,
            link: None,
        }
    }

    /// Start `id`'s holder on a thread of its own and keep the start going
    /// until the returned sender says so.
    fn start_slowly(
        id: &'static str,
    ) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let (finish, finished) = std::sync::mpsc::channel::<()>();
        let (begun, begins) = std::sync::mpsc::channel();
        let start = std::thread::spawn(move || {
            with_new_slot(id, |slot| {
                begun.send(()).unwrap();
                // Not for ever: a test that fails must also end.
                let _ = finished.recv_timeout(SOON);
                *slot = Some(stand_in_holder());
            })
        });
        begins.recv().unwrap();
        (finish, start)
    }

    fn has_slot(id: &str) -> bool {
        slots().lock().unwrap().contains_key(id)
    }

    const SOON: std::time::Duration = std::time::Duration::from_secs(20);
    const A_WHILE: std::time::Duration = std::time::Duration::from_millis(200);

    #[test]
    fn a_session_that_is_starting_holds_up_no_other() {
        let (finish, start) = start_slowly("slow-start");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            with_new_slot("quick-start", |slot| *slot = Some(stand_in_holder()));
            let found = session_net("quick-start").is_some();
            stop_session_namespace("quick-start");
            tx.send((found, has_session_namespace("quick-start")))
                .unwrap();
        });
        let other = rx.recv_timeout(SOON / 2);
        let _ = finish.send(());
        start.join().unwrap();
        stop_session_namespace("slow-start");
        assert_eq!(other, Ok((true, false)));
    }

    #[test]
    fn whoever_asks_during_a_start_waits_for_its_holder() {
        let (finish, start) = start_slowly("asked-early");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(session_net("asked-early").is_some()).unwrap());
        assert!(rx.recv_timeout(A_WHILE).is_err(), "answered too early");
        finish.send(()).unwrap();
        start.join().unwrap();
        assert_eq!(rx.recv_timeout(SOON), Ok(true));
        stop_session_namespace("asked-early");
    }

    #[test]
    fn a_stop_during_a_start_ends_what_the_start_made() {
        let (finish, start) = start_slowly("stopped-early");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            stop_session_namespace("stopped-early");
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(A_WHILE).is_err(), "stopped too early");
        finish.send(()).unwrap();
        start.join().unwrap();
        rx.recv_timeout(SOON).unwrap();
        assert!(!has_session_namespace("stopped-early"));
        assert!(!has_slot("stopped-early"), "nothing is left of it");
    }

    #[test]
    fn a_slot_somebody_waits_for_stays_when_its_holder_goes() {
        with_new_slot("handed-over", |slot| *slot = Some(stand_in_holder()));
        let waiting = slots().lock().unwrap()["handed-over"].clone();
        stop_session_namespace("handed-over");
        // The next start already has the slot in hand: what it puts there
        // must be found.
        in_slot("handed-over", waiting, |slot| {
            *slot = Some(stand_in_holder())
        });
        assert!(has_session_namespace("handed-over"));
        stop_session_namespace("handed-over");
        assert!(!has_slot("handed-over"));
    }

    #[test]
    fn asking_for_a_session_that_never_started_leaves_nothing() {
        assert!(session_net("never-started").is_none());
        assert!(!has_session_namespace("never-started"));
        stop_session_namespace("never-started");
        assert!(!has_slot("never-started"));
        with_new_slot("failed-start", |slot| assert!(slot.is_none()));
        assert!(!has_slot("failed-start"));
    }

    /// One worker, as on a small server: a start and everything that waits
    /// for it must leave it to the other tasks.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_start_leaves_the_async_workers_to_others() {
        let (finish, start) = start_slowly("off-worker");
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let began = std::time::Instant::now();
        let waits = tokio::spawn(async { session_net("off-worker").is_some() });
        let starts = tokio::spawn(async move { off_the_workers(|| ended.recv_timeout(SOON)) });
        // Both are at it by now, unless the first keeps the only worker.
        std::thread::sleep(A_WHILE);
        tokio::spawn(async {}).await.unwrap();
        let other = began.elapsed();
        let _ = finish.send(());
        let _ = end.send(());
        start.join().unwrap();
        assert!(other < SOON / 2, "another task waited {other:?}");
        assert!(waits.await.unwrap());
        assert!(starts.await.unwrap().is_ok());
        stop_session_namespace("off-worker");
    }
}

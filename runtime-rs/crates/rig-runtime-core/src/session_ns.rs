//! Who a session process runs as, and the namespaces a session's processes
//! share.
//!
//! # Identity
//!
//! A runtime that runs as root (the hosted runtime's pod) never starts a
//! session process as root: the sandbox helper drops to the session's uid and
//! gid (and clears supplementary groups) before it executes bwrap, so bwrap runs
//! unprivileged, puts the process in a user namespace it owns, and drops every
//! capability. The uid is `RIG_SESSION_UID`/`RIG_SESSION_GID` (default
//! `10000:10000`), or the owner of a `host` workdir outside the data dir when
//! that owner is not root, so the session can write the directory it binds.
//! A runtime that is not root (a laptop, a rig box) already runs bwrap
//! unprivileged; nothing changes uid there.
//!
//! The session's files (home, workdir under the data dir, nix overlay, the
//! secret-guard socket) are chowned to that identity before any process of the
//! session starts ([`own_session_files`]). The record files beside the home
//! (`meta.json`, `dev-env.json`, …) stay the runtime's.
//!
//! # One PID namespace per session
//!
//! Each session has a holder: an unprivileged bwrap with `--unshare-user
//! --unshare-pid` whose command is this binary blocking on a pipe the runtime
//! keeps open (`__rig-sandbox hold`). bwrap's own init is PID 1 of the
//! namespace and reaps orphans. Every other process of the session enters with
//! `bwrap --userns FD --pidns FD`, so execs, shells, SSH channels, the harness,
//! MCP servers and triggers see one another and nothing else: a `nohup … &`
//! started by one exec is still there, and visible, in the next one. Services
//! add `--unshare-pid` on top, a child namespace of the session's, so stopping
//! one still kills its whole tree.
//!
//! The holder lives until the session stops, parks, or the runtime exits
//! (the pipe closes with the process, on a crash too): closing it ends the hold, bwrap's init exits, and the kernel kills
//! everything left in the namespace. A runtime restart therefore ends every
//! session process, as it already did for services.
//!
//! The helper is this binary (`/proc/self/exe __rig-sandbox …`), enabled by the
//! `rig-runtime` main ([`enable_helper`]). Without it (unit tests) or with a
//! bwrap that lacks `--userns`/`--pidns`, every process gets its own
//! `--unshare-pid` instead: still isolated from the runtime and other sessions,
//! but an exec's background processes end with it.

use std::collections::HashMap;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rig_core::core::error::RigError;

use crate::log::runtime_log;
use crate::session_fs::SessionFs;

/// First argument that turns the runtime binary into the sandbox helper.
pub const HELPER_ARG: &str = "__rig-sandbox";
/// The session uid and gid when `RIG_SESSION_UID`/`RIG_SESSION_GID` are unset.
pub const DEFAULT_SESSION_ID: u32 = 10000;
/// What the hold writes on stderr once it runs.
const HOLD_READY: &str = "rig-sandbox: holding";
/// Owner marker beside the home: the identity the last full chown applied.
const OWNER_MARKER: &str = ".rig-owner";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub uid: u32,
    pub gid: u32,
}

/// A session's namespaces as the holder created them: the holder's PID (in the
/// runtime's namespace) and the inode numbers that guard against PID reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NsRef {
    pub pid: u32,
    pub user_ino: u64,
    pub pid_ino: u64,
}

impl NsRef {
    fn arg(&self) -> String {
        format!("{}:{}:{}", self.pid, self.user_ino, self.pid_ino)
    }

    fn parse(text: &str) -> Option<Self> {
        let parts: Vec<u64> = text
            .split(':')
            .map(|p| p.parse::<u64>().ok())
            .collect::<Option<_>>()?;
        let [pid, user_ino, pid_ino] = parts[..] else {
            return None;
        };
        Some(Self {
            pid: u32::try_from(pid).ok()?,
            user_ino,
            pid_ino,
        })
    }
}

static HELPER: OnceLock<String> = OnceLock::new();

/// Let session processes enter through this binary's `__rig-sandbox` mode.
/// Only a binary whose `main` calls [`helper_main`] first may call this.
pub fn enable_helper() {
    enable_helper_at("/proc/self/exe");
}

/// [`enable_helper`] with another binary that runs [`helper_main`] (tests use
/// the built `rig-runtime`). The first call wins.
pub fn enable_helper_at(path: impl Into<String>) {
    let _ = HELPER.set(path.into());
}

/// The helper program, when enabled (`RIG_SANDBOX_HELPER` names one for tests).
pub fn helper() -> Option<String> {
    if let Some(helper) = HELPER.get() {
        return Some(helper.clone());
    }
    std::env::var("RIG_SANDBOX_HELPER")
        .ok()
        .filter(|value| !value.is_empty())
}

pub fn runtime_is_root() -> bool {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

/// `RIG_SESSION_UID` / `RIG_SESSION_GID`, never root. Read once.
pub fn configured_identity() -> Identity {
    static CONFIGURED: OnceLock<Identity> = OnceLock::new();
    *CONFIGURED.get_or_init(read_configured_identity)
}

fn read_configured_identity() -> Identity {
    fn read(key: &str) -> u32 {
        match std::env::var(key).ok().map(|v| v.trim().parse::<u32>()) {
            None => DEFAULT_SESSION_ID,
            Some(Ok(0)) | Some(Err(_)) => {
                runtime_log(format!(
                    "{key} must be a non-zero number; using {DEFAULT_SESSION_ID}"
                ));
                DEFAULT_SESSION_ID
            }
            Some(Ok(value)) => value,
        }
    }
    Identity {
        uid: read("RIG_SESSION_UID"),
        gid: read("RIG_SESSION_GID"),
    }
}

/// `<data>/sessions/<id>/home` → `<data>`.
fn data_dir_of(home_dir: &str) -> Option<PathBuf> {
    Some(
        Path::new(home_dir)
            .parent()?
            .parent()?
            .parent()?
            .to_path_buf(),
    )
}

/// The identity a session's processes run as, or `None` when the runtime is
/// not root and they run as the runtime's own user.
pub fn session_identity(fs: &SessionFs) -> Option<Identity> {
    identity_at(&fs.home_dir, &fs.workdir_host_path)
}

/// [`session_identity`] from the home and workdir paths alone.
pub fn identity_at(home_dir: &str, workdir_host_path: &str) -> Option<Identity> {
    if !runtime_is_root() {
        return None;
    }
    Some(identity_for(
        home_dir,
        workdir_host_path,
        configured_identity(),
    ))
}

fn identity_for(home_dir: &str, workdir_host_path: &str, configured: Identity) -> Identity {
    let workdir = Path::new(workdir_host_path);
    let inside_data = data_dir_of(home_dir).is_some_and(|data| workdir.starts_with(data));
    if !inside_data && !workdir_host_path.is_empty() {
        if let Ok(meta) = std::fs::metadata(workdir) {
            if meta.uid() != 0 && meta.gid() != 0 {
                return Identity {
                    uid: meta.uid(),
                    gid: meta.gid(),
                };
            }
        }
    }
    configured
}

// ---------------------------------------------------------------------------
// Ownership

/// Chown the session's writable files to its identity, and let that identity
/// traverse the data dir down to them (bwrap resolves its bind sources as the
/// session user). A no-op when the runtime is not root.
///
/// The home and the secret-guard socket are walked at every start (the runtime
/// writes secret files there first); the workdir and the nix overlay only when
/// the owner marker differs, which is how sessions created by an older runtime
/// are migrated on their first start after the upgrade.
pub fn own_session_files(fs: &SessionFs) -> Result<(), RigError> {
    let Some(identity) = session_identity(fs) else {
        return Ok(());
    };
    own_session_files_as(fs, identity)
}

pub fn own_session_files_as(fs: &SessionFs, identity: Identity) -> Result<(), RigError> {
    let home = Path::new(&fs.home_dir);
    let Some(session_dir) = home.parent() else {
        return Ok(());
    };
    let marker = session_dir.join(OWNER_MARKER);
    let stamp = format!("{}:{}", identity.uid, identity.gid);
    let full = std::fs::read_to_string(&marker).ok().as_deref() != Some(stamp.as_str());
    let data_dir = data_dir_of(&fs.home_dir);
    let err = |path: &Path, e: std::io::Error| {
        RigError::new(format!(
            "cannot hand {} to uid {}: {e}",
            path.display(),
            identity.uid
        ))
    };

    let mut roots: Vec<PathBuf> = vec![home.to_path_buf()];
    if full {
        for dir in [&fs.nix_upper, &fs.nix_work, &fs.nix_state]
            .into_iter()
            .flatten()
        {
            roots.push(PathBuf::from(dir));
        }
        let workdir = Path::new(&fs.workdir_host_path);
        if data_dir
            .as_deref()
            .is_some_and(|data| workdir.starts_with(data))
        {
            roots.push(workdir.to_path_buf());
        }
    }
    for root in &roots {
        if root.exists() {
            chown_tree(root, identity).map_err(|e| err(root, e))?;
        }
    }
    let sock = crate::secret_guard::secret_guard_socket_path(home);
    if std::fs::symlink_metadata(&sock).is_ok() {
        chown_entry(&sock, identity).map_err(|e| err(&sock, e))?;
    }
    // The nix overlay's parent holds upper and work, which must share it.
    if let Some(nix_dir) = fs.nix_upper.as_deref().and_then(|u| Path::new(u).parent()) {
        if nix_dir.exists() {
            chown_entry(nix_dir, identity).map_err(|e| err(nix_dir, e))?;
        }
    }

    if let Some(data) = data_dir.as_deref() {
        let mut targets: Vec<PathBuf> = vec![session_dir.to_path_buf()];
        targets.push(PathBuf::from(&fs.workdir_host_path));
        targets.push(PathBuf::from(crate::bwrap::nix_store_source(
            &fs.root_store_path,
        )));
        for target in targets {
            grant_traverse(data, &target).map_err(|e| err(&target, e))?;
        }
    }
    if full {
        std::fs::write(&marker, &stamp).map_err(|e| err(&marker, e))?;
    }
    Ok(())
}

fn chown_entry(path: &Path, identity: Identity) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.uid() == identity.uid && meta.gid() == identity.gid {
        return Ok(());
    }
    std::os::unix::fs::lchown(path, Some(identity.uid), Some(identity.gid))
}

/// `lchown` every entry under `root` that the identity does not own yet. Never
/// follows a symlink and never leaves `root`'s filesystem, so a link the agent
/// planted cannot point the runtime at a file of its own.
fn chown_tree(root: &Path, identity: Identity) -> std::io::Result<()> {
    let device = std::fs::symlink_metadata(root)?.dev();
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if meta.dev() != device {
            continue;
        }
        if meta.uid() != identity.uid || meta.gid() != identity.gid {
            match std::os::unix::fs::lchown(&path, Some(identity.uid), Some(identity.gid)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
        }
        if meta.file_type().is_dir() {
            match std::fs::read_dir(&path) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        stack.push(entry.path());
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// Add search (`o+x`) to every directory from `data_dir` down to `target`'s
/// parent, and to `target` when it is a directory. Listing stays closed.
fn grant_traverse(data_dir: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let Ok(rest) = target.strip_prefix(data_dir) else {
        return Ok(());
    };
    let mut current = data_dir.to_path_buf();
    let mut chain = vec![current.clone()];
    for part in rest.components() {
        current.push(part);
        chain.push(current.clone());
    }
    for dir in chain {
        let Ok(meta) = std::fs::symlink_metadata(&dir) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let mode = meta.permissions().mode();
        if mode & 0o001 == 0 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode | 0o001))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Holders

struct Holder {
    child: std::process::Child,
    /// The pipe the hold reads; dropping it ends the namespace.
    lifeline: Option<std::process::ChildStdin>,
    ns: NsRef,
    identity: Option<Identity>,
}

impl Holder {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
            && ns_inode(self.ns.pid, "user") == Some(self.ns.user_ino)
            && ns_inode(self.ns.pid, "pid") == Some(self.ns.pid_ino)
    }

    fn end(mut self) {
        drop(self.lifeline.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn holders() -> &'static Mutex<HashMap<String, Holder>> {
    static HOLDERS: OnceLock<Mutex<HashMap<String, Holder>>> = OnceLock::new();
    HOLDERS.get_or_init(|| Mutex::new(HashMap::new()))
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
) -> Vec<String> {
    let mut argv = helper_prefix(helper, identity, None);
    argv.push(bwrap.to_string());
    for flag in [
        "--unshare-user",
        "--unshare-pid",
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
        "--ro-bind".into(),
        exe,
        "/rig-hold".into(),
        "/rig-hold".into(),
        HELPER_ARG.into(),
        "hold".into(),
    ]);
    argv
}

fn helper_prefix(helper: &str, identity: Option<Identity>, ns: Option<NsRef>) -> Vec<String> {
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
    argv.push("--".to_string());
    argv
}

fn spawn_holder(helper: &str, bwrap: &str, identity: Option<Identity>) -> Result<Holder, RigError> {
    // The helper is the hold too: `/proc/self/exe` resolves to the runtime.
    let exe = std::fs::canonicalize(helper)
        .map_err(|e| RigError::new(format!("cannot resolve the runtime binary: {e}")))?;
    let argv = holder_argv(helper, bwrap, &exe, identity);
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
    let (Some(user_ino), Some(pid_ino)) = (ns_inode(pid, "user"), ns_inode(pid, "pid")) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RigError::new("the session namespace exited at once"));
    };
    let lifeline = child.stdin.take();
    Ok(Holder {
        child,
        lifeline,
        ns: NsRef {
            pid,
            user_ino,
            pid_ino,
        },
        identity,
    })
}

/// The session's namespaces, starting its holder when it has none. `None` when
/// processes cannot join one here (no helper, an old bwrap, or a failed start,
/// which is logged): they then get their own PID namespace each.
pub fn session_namespace(
    session_id: &str,
    bwrap: &str,
    identity: Option<Identity>,
) -> Option<NsRef> {
    let helper = helper()?;
    if !bwrap_can_join(bwrap) {
        return None;
    }
    let mut holders = holders().lock().expect("session holders");
    if let Some(holder) = holders.get_mut(session_id) {
        if holder.alive() && holder.identity == identity {
            return Some(holder.ns);
        }
        if let Some(stale) = holders.remove(session_id) {
            stale.end();
        }
    }
    match spawn_holder(&helper, bwrap, identity) {
        Ok(holder) => {
            let ns = holder.ns;
            holders.insert(session_id.to_string(), holder);
            Some(ns)
        }
        Err(err) => {
            runtime_log(format!("session {session_id}: {}", err.message));
            None
        }
    }
}

/// End the session's namespace: every process still in it is killed.
pub fn stop_session_namespace(session_id: &str) {
    let holder = holders()
        .lock()
        .expect("session holders")
        .remove(session_id);
    if let Some(holder) = holder {
        holder.end();
    }
}

/// Whether the session has a live holder (tests, diagnostics).
pub fn has_session_namespace(session_id: &str) -> bool {
    holders()
        .lock()
        .expect("session holders")
        .get_mut(session_id)
        .is_some_and(Holder::alive)
}

/// Prefix `bwrap_argv` with the helper: drop to `identity`, join `ns`.
/// Without a helper the argv is returned unchanged.
pub fn wrap(bwrap_argv: Vec<String>, identity: Option<Identity>, ns: Option<NsRef>) -> Vec<String> {
    let Some(helper) = helper() else {
        return bwrap_argv;
    };
    if identity.is_none() && ns.is_none() {
        return bwrap_argv;
    }
    let mut argv = helper_prefix(&helper, identity, ns);
    argv.extend(bwrap_argv);
    argv
}

// ---------------------------------------------------------------------------
// Helper mode (runs in the forked child, before and instead of the runtime)

/// Run the `__rig-sandbox` mode when this process was started as the helper.
/// Call first in `main`, before any thread or runtime starts. Never returns
/// in helper mode.
pub fn helper_main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some(HELPER_ARG) {
        return;
    }
    let code = match args.get(2).map(String::as_str) {
        Some("hold") => hold(),
        Some("enter") => match enter(&args[3..]) {
            Ok(never) => match never {},
            Err(message) => {
                eprintln!("rig-sandbox: {message}");
                126
            }
        },
        _ => {
            eprintln!("rig-sandbox: unknown mode");
            2
        }
    };
    std::process::exit(code);
}

/// Hold the namespace until the runtime closes stdin. Not dumpable, so the
/// session cannot open its `/proc` entries.
fn hold() -> i32 {
    // SAFETY: plain prctl with constant arguments.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
    {
        use std::io::Write as _;
        let mut stderr = std::io::stderr();
        let _ = writeln!(stderr, "{HOLD_READY}");
        let _ = stderr.flush();
    }
    // The runtime stops reading stderr now; nothing else is written to it.
    let mut sink = [0u8; 64];
    let mut stdin = std::io::stdin();
    loop {
        match stdin.read(&mut sink) {
            Ok(0) => return 0,
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return 0,
        }
    }
}

enum Never {}

fn enter(args: &[String]) -> Result<Never, String> {
    use std::os::unix::process::CommandExt as _;
    let mut identity: Option<Identity> = None;
    let mut ns: Option<NsRef> = None;
    let mut uid: Option<u32> = None;
    let mut gid: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        let value = || {
            args.get(i + 1)
                .ok_or_else(|| format!("{} needs a value", args[i]))
        };
        match args[i].as_str() {
            "--uid" => uid = Some(value()?.parse().map_err(|_| "bad --uid")?),
            "--gid" => gid = Some(value()?.parse().map_err(|_| "bad --gid")?),
            "--ns" => ns = Some(NsRef::parse(value()?).ok_or("bad --ns")?),
            "--" => {
                i += 1;
                break;
            }
            other => return Err(format!("unknown option {other}")),
        }
        i += 2;
    }
    if let (Some(uid), Some(gid)) = (uid, gid) {
        identity = Some(Identity { uid, gid });
    }
    let mut command: Vec<String> = args[i..].to_vec();
    if command.is_empty() {
        return Err("no command".into());
    }
    // Resolve the program while the runtime's permissions still apply: the
    // session user may not traverse the directory it is linked from.
    if command[0].contains('/') {
        if let Ok(real) = std::fs::canonicalize(&command[0]) {
            command[0] = real.to_string_lossy().into_owned();
        }
    }
    if let Some(ns) = ns {
        // The holder's bwrap made two user namespaces: the outer one owns the
        // PID namespace (and maps the runtime's user to 0 for the setup), the
        // nested one maps the session user to itself. Join the outer to enter
        // the PID namespace and build the mounts, then switch to the nested
        // one (`--userns2`), so the command is the session user and not 0.
        let pid = open_ns(ns.pid, "pid", ns.pid_ino)?;
        let user = open_ns(ns.pid, "user", ns.user_ino)?;
        let owner = ns_ioctl(pid, NS_GET_USERNS)?;
        let parent = ns_ioctl(user, NS_GET_PARENT)?;
        if fd_inode(owner)? != fd_inode(parent)? {
            return Err("the session's user namespaces do not nest".into());
        }
        // SAFETY: `parent` is a descriptor this process owns and no longer needs.
        unsafe {
            libc::close(parent);
        }
        command.splice(
            1..1,
            [
                "--userns".to_string(),
                owner.to_string(),
                "--userns2".to_string(),
                user.to_string(),
                "--pidns".to_string(),
                pid.to_string(),
            ],
        );
    }
    if let Some(id) = identity {
        drop_to(id)?;
    }
    let err = std::process::Command::new(&command[0])
        .args(&command[1..])
        .exec();
    Err(format!("cannot run {}: {err}", command[0]))
}

/// Open `/proc/<pid>/ns/<kind>` without close-on-exec, checking it is still
/// the namespace the holder created and not a reused PID's.
fn open_ns(pid: u32, kind: &str, ino: u64) -> Result<i32, String> {
    use std::os::fd::IntoRawFd as _;
    let path = format!("/proc/{pid}/ns/{kind}");
    let file = std::fs::File::open(&path).map_err(|e| format!("{path}: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("{path}: {e}"))?;
    if meta.ino() != ino {
        return Err(format!("{path} is not the session's namespace any more"));
    }
    let fd = file.into_raw_fd();
    // SAFETY: fd is a valid descriptor this process owns.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
    }
    Ok(fd)
}

/// `NS_GET_USERNS`: the user namespace that owns a namespace.
const NS_GET_USERNS: libc::c_ulong = 0xb701;
/// `NS_GET_PARENT`: a user namespace's parent.
const NS_GET_PARENT: libc::c_ulong = 0xb702;

/// A namespace ioctl that answers a new descriptor, inherited across exec.
fn ns_ioctl(fd: i32, request: libc::c_ulong) -> Result<i32, String> {
    // SAFETY: `fd` is a namespace descriptor; the ioctl takes no argument.
    let got = unsafe { libc::ioctl(fd, request as _) };
    if got < 0 {
        return Err(format!(
            "namespace ioctl {request:#x}: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `got` is a descriptor the kernel just returned to this process.
    unsafe {
        let flags = libc::fcntl(got, libc::F_GETFD);
        libc::fcntl(got, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
    }
    Ok(got)
}

fn fd_inode(fd: i32) -> Result<u64, String> {
    // SAFETY: fstat on a descriptor this process owns, into a zeroed struct.
    unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        if libc::fstat(fd, &mut stat) != 0 {
            return Err(format!("fstat: {}", std::io::Error::last_os_error()));
        }
        Ok(stat.st_ino)
    }
}

fn drop_to(id: Identity) -> Result<(), String> {
    // SAFETY: plain libc calls; their results are checked.
    unsafe {
        if libc::geteuid() == 0 && libc::setgroups(0, std::ptr::null()) != 0 {
            return Err(format!("setgroups: {}", std::io::Error::last_os_error()));
        }
        if libc::setgid(id.gid) != 0 {
            return Err(format!(
                "setgid {}: {}",
                id.gid,
                std::io::Error::last_os_error()
            ));
        }
        if libc::setuid(id.uid) != 0 {
            return Err(format!(
                "setuid {}: {}",
                id.uid,
                std::io::Error::last_os_error()
            ));
        }
        if libc::getuid() != id.uid
            || libc::geteuid() != id.uid
            || libc::getgid() != id.gid
            || libc::getegid() != id.gid
            || (id.uid != 0 && libc::setuid(0) == 0)
        {
            return Err("could not drop root".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fs_at(data: &Path, workdir: &Path) -> SessionFs {
        SessionFs {
            home_dir: data.join("sessions/s1/home").to_string_lossy().into_owned(),
            workdir_host_path: workdir.to_string_lossy().into_owned(),
            guest_workdir: crate::bwrap::GUEST_WORKDIR.to_string(),
            root_store_path: "/nix/store/abc-root".into(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        }
    }

    #[test]
    fn ns_refs_round_trip_and_reject_garbage() {
        let ns = NsRef {
            pid: 42,
            user_ino: 4026531837,
            pid_ino: 4026531836,
        };
        assert_eq!(NsRef::parse(&ns.arg()), Some(ns));
        for bad in ["", "1:2", "a:b:c", "1:2:3:4x", "99999999999:1:1"] {
            assert_eq!(NsRef::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_data_dir_workdir_uses_the_configured_identity() {
        let dir = tempfile::tempdir().unwrap();
        let workdir = dir.path().join("sessions/s1/workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let configured = Identity {
            uid: 10000,
            gid: 10000,
        };
        assert_eq!(
            {
                let fs = fs_at(dir.path(), &workdir);
                identity_for(&fs.home_dir, &fs.workdir_host_path, configured)
            },
            configured
        );
    }

    #[test]
    fn a_host_workdir_runs_as_its_owner() {
        let data = tempfile::tempdir().unwrap();
        let host = tempfile::tempdir().unwrap();
        let meta = std::fs::metadata(host.path()).unwrap();
        let configured = Identity {
            uid: 10000,
            gid: 10000,
        };
        let fs = fs_at(data.path(), host.path());
        let got = identity_for(&fs.home_dir, &fs.workdir_host_path, configured);
        if meta.uid() == 0 {
            assert_eq!(got, configured, "a root-owned host dir keeps the default");
        } else {
            assert_eq!(
                got,
                Identity {
                    uid: meta.uid(),
                    gid: meta.gid()
                }
            );
        }
    }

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
        );
        let joined = argv.join(" ");
        assert!(
            joined.starts_with("/proc/self/exe __rig-sandbox enter --uid 7 --gid 8 -- /bin/bwrap --unshare-user --unshare-pid --new-session --cap-drop ALL --info-fd 1 "),
            "{joined}"
        );
        assert!(!joined.contains("/nix/store"), "{joined}");
        assert!(joined.ends_with(&format!(
            "--dev /dev --ro-bind {} /rig-hold /rig-hold __rig-sandbox hold",
            exe.display()
        )));
        // The test binary itself is dynamic on every dev host.
        assert!(is_dynamic(
            &std::fs::canonicalize("/proc/self/exe").unwrap()
        ));
    }

    #[test]
    fn chown_tree_never_follows_a_link_out() {
        if !runtime_is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::write(&outside, "runtime").unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("a/b")).unwrap();
        std::fs::write(home.join("a/b/f"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, home.join("link")).unwrap();
        let id = Identity {
            uid: 12345,
            gid: 12345,
        };
        chown_tree(&home, id).unwrap();
        assert_eq!(std::fs::metadata(home.join("a/b/f")).unwrap().uid(), 12345);
        assert_eq!(
            std::fs::symlink_metadata(home.join("link")).unwrap().uid(),
            12345
        );
        assert_eq!(std::fs::metadata(&outside).unwrap().uid(), 0);
    }

    #[test]
    fn grant_traverse_adds_search_only_inside_the_data_dir() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let session = data.join("sessions/s1");
        std::fs::create_dir_all(&session).unwrap();
        for d in [&data, &data.join("sessions"), &session] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        grant_traverse(&data, &session).unwrap();
        for d in [&data, &data.join("sessions"), &session] {
            assert_eq!(
                std::fs::metadata(d).unwrap().permissions().mode() & 0o777,
                0o701
            );
        }
        assert_eq!(
            std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
            0o700,
            "above the data dir is left alone"
        );
        // A path outside the data dir is ignored.
        grant_traverse(&data, Path::new("/nix/store")).unwrap();
    }
}

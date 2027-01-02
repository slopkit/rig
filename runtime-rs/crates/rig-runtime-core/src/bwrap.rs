//! Bubblewrap argv construction — the session sandbox boundary.
//!
//! Ported verbatim from `runtime/src/bwrap.ts`. Exact flag order matters: the
//! argv tests lock it. Environment isolation defaults to `--clearenv`, so host
//! tokens, SSH agent sockets, and CI credentials never reach agent processes.

use std::path::{Path, PathBuf};

use rig_core::core::env::env_first;
use rig_core::core::error::RigError;
use rig_core::core::guest_workdir::{guest_workdir_decision, WorkdirRefusal};
use rig_nix::bin::which_on_path;

use crate::session_fs::SessionFs;

/// Guest path the session home is bound onto.
pub use rig_core::core::guest_workdir::{GUEST_HOME, GUEST_WORKDIR};

const TLS_CA_BUNDLE: &str = "/etc/ssl/certs/ca-bundle.crt";

/// TLS env for the CA bundle shipped by the base layer (`pkgs.cacert`). Git
/// and libcurl ignore `SSL_CERT_FILE`, so point them at the bundle explicitly —
/// without these, `git fetch` fails with "unable to get local issuer
/// certificate" inside the sandbox.
pub fn session_tls_env() -> [(&'static str, &'static str); 5] {
    [
        ("SSL_CERT_FILE", TLS_CA_BUNDLE),
        ("NIX_SSL_CERT_FILE", TLS_CA_BUNDLE),
        ("NODE_EXTRA_CA_CERTS", TLS_CA_BUNDLE),
        ("GIT_SSL_CAINFO", TLS_CA_BUNDLE),
        ("CURL_CA_BUNDLE", TLS_CA_BUNDLE),
    ]
}

/// Host directory that bwrap binds onto `/nix/store`.
pub fn nix_store_source(root_store_path: &str) -> String {
    let marker = "/nix/store/";
    match root_store_path.find(marker) {
        Some(i) => root_store_path[..i + marker.len() - 1].to_string(),
        None => "/nix/store".to_string(),
    }
}

/// Join an absolute guest path onto a host session-root directory.
fn path_in_root(root: &str, guest_path: &str) -> PathBuf {
    let mut path = PathBuf::from(root);
    for segment in guest_path.split('/').filter(|s| !s.is_empty()) {
        path.push(segment);
    }
    path
}

/// True when the command at `abs_path` resolves inside the session root,
/// including store-absolute symlinks.
fn command_resolves_in_root(root: &str, abs_path: &str) -> bool {
    let candidate = path_in_root(root, abs_path);
    let Ok(meta) = std::fs::symlink_metadata(&candidate) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        let Ok(target) = std::fs::read_link(&candidate) else {
            return false;
        };
        let target = target.to_string_lossy();
        if !target.starts_with('/') {
            let base = candidate.parent().unwrap_or_else(|| Path::new("."));
            return base.join(target.as_ref()).exists();
        }
        if path_in_root(root, &target).exists() {
            return true;
        }
        if let Some(rest) = target.strip_prefix("/nix/store/") {
            return Path::new(&nix_store_source(root)).join(rest).exists();
        }
        return false;
    }
    meta.is_file()
}

/// Bind the host command over a dangling store symlink in the session root.
pub fn host_command_overlay(command: &[String], root_store_path: Option<&str>) -> Vec<String> {
    let Some(requested) = command.first() else {
        return Vec::new();
    };
    if !requested.starts_with('/') {
        return Vec::new();
    }
    if let Some(root) = root_store_path {
        if command_resolves_in_root(root, requested) {
            return Vec::new();
        }
    }
    let name = requested.rsplit('/').next().unwrap_or(requested);
    let source = if Path::new(requested).exists() {
        PathBuf::from(requested)
    } else {
        let Some(found) = which_on_path(name) else {
            return Vec::new();
        };
        found
    };
    let resolved = std::fs::canonicalize(&source)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| source.to_string_lossy().into_owned());
    vec!["--ro-bind".to_string(), resolved.clone(), resolved]
}

/// Set when the sandbox should keep the host environment for debugging.
pub fn bwrap_keep_host_env() -> bool {
    matches!(
        env_first(&["RIG_BWRAP_KEEP_ENV", "KIT_BWRAP_KEEP_ENV"]).as_deref(),
        Some("1")
    )
}

/// Whether a sandbox spawn starts from an empty environment: always, unless
/// `RIG_BWRAP_KEEP_ENV=1` asks for the host's. `--clearenv` only cleans the
/// command: bwrap itself keeps what it was started with, and with
/// `--unshare-pid` it stays in the sandbox as PID 1, readable through
/// `/proc/1/environ` by the session user.
pub fn spawn_clears_env() -> bool {
    !bwrap_keep_host_env()
}

/// The command that runs `argv`, a sandbox entry ([`bwrap_enter_args`]), with
/// nothing of the runtime's environment and with its `--setenv` options out of
/// sight. Those hold the session's secrets, and every user of the host can
/// read a process's arguments, so bwrap gets them from memory (`--args FD`)
/// and closes it.
///
/// Of the runtime's descriptors the child keeps the standard streams and what
/// `argv` names. Close-on-exec alone does not see to that: a library that opens
/// a descriptor and marks it in a second step (portable-pty's `openpty`) leaves
/// a moment in which a child for another session would inherit it.
///
/// On an error the directories `argv` binds by descriptor are released.
pub fn sandbox_command(argv: &[String]) -> Result<std::process::Command, RigError> {
    build_sandbox_command(argv).inspect_err(|_| held_dirs::release(argv))
}

fn build_sandbox_command(argv: &[String]) -> Result<std::process::Command, RigError> {
    use std::io::{Seek as _, Write as _};
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::process::CommandExt as _;

    let mut command = std::process::Command::new(&argv[0]);
    if spawn_clears_env() {
        command.env_clear();
    }
    let most = most_descriptors();
    // First of all: what is lifted below, and by `held_dirs::inherit`, stays so.
    // SAFETY: only async-signal-safe system calls run in the child.
    unsafe {
        command.pre_exec(move || mark_all_close_on_exec(most));
    }
    let env = setenv_run(argv);
    if env.is_empty() {
        command.args(&argv[1..]);
        return Ok(command);
    }
    // The values are a client's, and a NUL would end one and start an option of
    // the sandbox's own.
    if argv[env.clone()].iter().any(|arg| arg.contains('\0')) {
        return Err(RigError::new(
            "a session's environment cannot hold a NUL character",
        ));
    }
    let failed =
        |e: std::io::Error| RigError::new(format!("cannot hand the sandbox its environment: {e}"));
    // SAFETY: the name is a C string; the descriptor is new and owned here.
    let mut memory = unsafe {
        let fd = libc::memfd_create(c"rig-sandbox-env".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 {
            return Err(failed(std::io::Error::last_os_error()));
        }
        std::fs::File::from_raw_fd(fd)
    };
    for arg in &argv[env.clone()] {
        memory.write_all(arg.as_bytes()).map_err(failed)?;
        memory.write_all(&[0]).map_err(failed)?;
    }
    memory.rewind().map_err(failed)?;
    command
        .args(&argv[1..env.start])
        .args(["--args".to_string(), memory.as_raw_fd().to_string()])
        .args(&argv[env.end..]);
    // Close-on-exec is lifted in this child alone, so no process started at
    // the same moment inherits another session's secrets. The closure owns the
    // memory: it lives as long as the command.
    // SAFETY: fcntl is async-signal-safe.
    unsafe {
        command.pre_exec(
            move || match libc::fcntl(memory.as_raw_fd(), libc::F_SETFD, 0) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            },
        );
    }
    Ok(command)
}

/// One more than the highest descriptor this process can hold.
fn most_descriptors() -> libc::c_int {
    // SAFETY: getrlimit fills the struct it is given.
    unsafe {
        let mut limit: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
            return 1 << 20;
        }
        limit.rlim_cur.min(1 << 20) as libc::c_int
    }
}

/// Mark every descriptor above the standard streams close-on-exec. For a child
/// between fork and exec: only async-signal-safe calls, no allocation.
fn mark_all_close_on_exec(most: libc::c_int) -> std::io::Result<()> {
    const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
    // SAFETY: the call touches no memory.
    unsafe {
        // The bare system call: not every libc has a wrapper.
        if libc::syscall(
            libc::SYS_close_range,
            3 as libc::c_uint,
            libc::c_uint::MAX,
            CLOSE_RANGE_CLOEXEC,
        ) == 0
        {
            return Ok(());
        }
    }
    // Before Linux 5.11, or a seccomp filter that does not know it.
    mark_each_close_on_exec(most)
}

fn mark_each_close_on_exec(most: libc::c_int) -> std::io::Result<()> {
    for fd in 3..most {
        // SAFETY: fcntl on a descriptor number; failure is reported.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 && libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

/// Make the terminal behind `master` (a PTY's master side) the standard streams
/// and the controlling terminal of `command`, in a session of its own.
pub fn on_terminal(
    command: &mut std::process::Command,
    master: std::os::fd::RawFd,
) -> std::io::Result<()> {
    use std::os::fd::FromRawFd as _;
    use std::os::unix::process::CommandExt as _;

    // By descriptor, not by its /dev/pts name.
    // SAFETY: the descriptor is new and owned here.
    let terminal = unsafe {
        let fd = libc::ioctl(
            master,
            libc::TIOCGPTPEER as _,
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
        );
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        std::fs::File::from_raw_fd(fd)
    };
    command
        .stdin(terminal.try_clone()?)
        .stdout(terminal.try_clone()?)
        .stderr(terminal);
    // SAFETY: setsid and ioctl are async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            // Without a controlling terminal a resize signals nobody and
            // Ctrl-C interrupts nothing.
            if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

/// Where the `--setenv NAME VALUE` options of a sandbox entry are: the builders
/// write them in one run, before the command.
fn setenv_run(argv: &[String]) -> std::ops::Range<usize> {
    let Some(start) = argv.iter().position(|arg| arg == "--setenv") else {
        return 0..0;
    };
    let mut end = start;
    while argv.get(end).is_some_and(|arg| arg == "--setenv") && end + 3 <= argv.len() {
        end += 3;
    }
    start..end
}

/// `RIG_BWRAP_KEEP_ENV=1` on a root runtime: refused, since it would hand the
/// runtime's environment to bwrap's PID 1, which the session can read.
fn refuse_kept_env_as_root() -> Result<(), RigError> {
    if bwrap_keep_host_env() && crate::session_ns::runtime_is_root() {
        return Err(RigError::new(
            "RIG_BWRAP_KEEP_ENV=1 is refused on a root runtime: it would give sessions the runtime's environment",
        ));
    }
    Ok(())
}

/// Overlay host resolver files onto session-root placeholders. `/etc/hosts`
/// is the runtime's public-address one when the operator names hosts for it
/// ([`crate::session_net::public_hosts_file`]); on a root runtime
/// `/etc/resolv.conf` names the session's own resolver
/// ([`crate::session_net::session_resolv_file`]).
pub fn host_resolver_binds() -> Vec<String> {
    let mut out = Vec::new();
    let hosts = crate::session_net::public_hosts_file();
    let resolv = crate::session_net::session_resolv_file();
    for path in ["/etc/resolv.conf", "/etc/hosts"] {
        let source = match (&hosts, &resolv, path) {
            (Some(file), _, "/etc/hosts") | (_, Some(file), "/etc/resolv.conf") => {
                file.to_string_lossy().into_owned()
            }
            _ => path.to_string(),
        };
        if Path::new(&source).exists() {
            out.push("--ro-bind".to_string());
            out.push(source);
            out.push(path.to_string());
        }
    }
    out
}

/// Bind the Nix store that contains this root (shared `/data/store` or host).
/// Where a session sees its workspace's shellHook (read-only).
pub const DEV_ENV_HOOK: &str = "/tmp/.rig-dev-env-hook.sh";

pub fn nix_store_bind(root_store_path: &str) -> Vec<String> {
    vec![
        "--ro-bind".to_string(),
        nix_store_source(root_store_path),
        "/nix/store".to_string(),
    ]
}

/// Why `path` cannot be a guest workdir, or `None` when it can.
///
/// A guest workdir is the client's `cwd`, so it is attacker-controlled from the
/// runtime's point of view. It must be one normalized absolute path that fits
/// the sandbox layout: never the agent home (which is bound separately) and
/// never a top-level directory the sandbox itself needs. The layout decision is
/// shared with the CLI ([`rig_core::core::guest_workdir`]); this maps its
/// reasons to the runtime's wording.
pub fn guest_workdir_error(path: &str) -> Option<String> {
    // The default layout puts the workdir inside the home on purpose. Callers
    // pass the session's resolved guest path here, so refusing this one refused
    // every session that had no client path.
    if path == GUEST_WORKDIR {
        return None;
    }
    if !path.starts_with('/') {
        return Some(format!("guest workdir must be absolute: {path}"));
    }
    let decision = guest_workdir_decision(path);
    // The root refusal precedes the segment checks; reserved roots and the
    // agent home follow them, so no message moves.
    if let Err(WorkdirRefusal::Root) = decision {
        return Some(refusal_message(WorkdirRefusal::Root));
    }
    for segment in path.split('/').skip(1) {
        if segment.is_empty() {
            return Some(format!(
                "guest workdir must not contain empty segments: {path}"
            ));
        }
        if segment == "." || segment == ".." {
            return Some(format!(
                "guest workdir must not contain relative segments: {path}"
            ));
        }
    }
    decision.err().map(refusal_message)
}

/// The runtime's wording for a shared guest-workdir refusal.
fn refusal_message(refusal: WorkdirRefusal) -> String {
    match refusal {
        WorkdirRefusal::Root => "guest workdir cannot be the sandbox root".to_string(),
        WorkdirRefusal::ReservedTopLevel { directory } => {
            format!("guest workdir cannot be under /{directory}: the sandbox needs it")
        }
        WorkdirRefusal::AgentHome => {
            format!("guest workdir cannot be inside the agent home ({GUEST_HOME})")
        }
    }
}

/// Whether `path` lies inside the agent home without being the default
/// workdir: the one place a guest workdir needs a home mapping.
pub fn is_inside_guest_home(path: &str) -> bool {
    path != GUEST_WORKDIR && path.starts_with(&format!("{GUEST_HOME}/"))
}

/// [`guest_workdir_error`] for a session whose host workdir is known: a guest
/// path inside the agent home is allowed when it is a home mapping
/// ([`home_workdir_error`]), and only then.
pub fn guest_workdir_error_for(
    path: &str,
    workdir_host_path: &str,
    home_dir: &str,
) -> Option<String> {
    if is_inside_guest_home(path) {
        return home_workdir_error(path, workdir_host_path, home_dir);
    }
    guest_workdir_error(path)
}

/// Why a guest workdir inside the agent home is not a home mapping, or `None`
/// when it is one.
///
/// A home mapping binds `$RIG_DATA_DIR/sessions/<H>/home/<rel>` of another
/// session `H` at `/home/agent/<rel>` (an editor's worktree). `H`'s
/// own `~/workdir` is a mount of `$RIG_DATA_DIR/workdirs/<name>`, so for
/// `/home/agent/workdir/<rel>` the host path is `workdirs/<name>/<rel>`. This
/// check is lexical: the host path must name exactly that place, with no `.`,
/// `..` or empty component. It never looks at `H`'s files, which `H`'s own
/// processes change at will: the bind itself is made from a descriptor that
/// [`held_dirs::open_mapped`] opens without following any link, at every
/// spawn. Which first components are free depends on the new session's
/// materialized home, checked once when it is prepared (`session_fs`).
pub fn home_workdir_error(path: &str, workdir_host_path: &str, home_dir: &str) -> Option<String> {
    let refused = || {
        Some(format!(
            "guest workdir cannot be inside the agent home ({GUEST_HOME})"
        ))
    };
    let Some(rel) = path.strip_prefix(&format!("{GUEST_HOME}/")) else {
        return refused();
    };
    let segments: Vec<&str> = rel.split('/').collect();
    if segments
        .iter()
        .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
    {
        return Some(format!("guest workdir must be a normalized path: {path}"));
    }
    let Some((own, sessions)) = mapping_sessions_dir(home_dir) else {
        return refused();
    };
    let in_workdir = segments[0] == "workdir";
    let root = if in_workdir {
        // The mount itself is the default layout, never a mapping.
        if segments.len() < 2 {
            return refused();
        }
        shared_workdirs_dir(sessions)
    } else {
        Some(sessions.to_path_buf())
    };
    let Some(below) = root
        .as_deref()
        .and_then(|root| Path::new(workdir_host_path).strip_prefix(root).ok())
    else {
        return refused();
    };
    let mut parts = Vec::new();
    for part in below.components() {
        match part {
            std::path::Component::Normal(name) => parts.push(name),
            _ => return refused(),
        }
    }
    if in_workdir {
        let [_name, rest @ ..] = parts.as_slice() else {
            return refused();
        };
        let same = rest
            .iter()
            .copied()
            .eq(segments[1..].iter().map(std::ffi::OsStr::new));
        return if same { None } else { refused() };
    }
    let [owner, owner_home, rest @ ..] = parts.as_slice() else {
        return refused();
    };
    if *owner == own
        || *owner_home != "home"
        || !rest
            .iter()
            .copied()
            .eq(segments.iter().map(std::ffi::OsStr::new))
    {
        return refused();
    }
    None
}

/// `<data>/sessions/<id>/home` → (`<id>`, `<data>/sessions`), lexically.
fn mapping_sessions_dir(home_dir: &str) -> Option<(&std::ffi::OsStr, &Path)> {
    let home = Path::new(home_dir);
    if home.file_name()? != "home" {
        return None;
    }
    let session_dir = home.parent()?;
    Some((session_dir.file_name()?, session_dir.parent()?))
}

/// `<data>/sessions` → `<data>/workdirs`, the persistent workdirs. Like the
/// sessions directory, no session writes the directory itself.
fn shared_workdirs_dir(sessions: &Path) -> Option<std::path::PathBuf> {
    Some(sessions.parent()?.join("workdirs"))
}

/// Whether `guest` is a mapping below the default workdir
/// (`/home/agent/workdir/<rel>`), where `~/workdir` stays a directory.
fn is_below_guest_workdir(guest: &str) -> bool {
    guest.starts_with(&format!("{GUEST_WORKDIR}/"))
}

/// Resolve the host bubblewrap binary (`RIG_BWRAP`/`KIT_BWRAP`, PATH, or
/// nix-portable's static bwrap).
pub fn resolve_bwrap() -> Result<String, RigError> {
    let override_bin = env_first(&["RIG_BWRAP", "KIT_BWRAP"]);
    if let Some(value) = override_bin {
        if !value.is_empty() {
            return Ok(value);
        }
    }
    if let Some(found) = which_on_path("bwrap") {
        return Ok(found.to_string_lossy().into_owned());
    }
    let home = rig_core::core::env::var("HOME").unwrap_or_default();
    let np_root = env_first(&["NP_LOCATION"])
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| home.clone());
    let candidates = [
        Path::new(&home).join(".local/bin/bwrap"),
        Path::new(&np_root).join(".nix-portable/bin/bwrap"),
        Path::new(&np_root).join("bin/bwrap"),
    ];
    for candidate in candidates {
        if candidate.exists() {
            return Ok(candidate.to_string_lossy().into_owned());
        }
    }
    Err(RigError::new(
        "bubblewrap (bwrap) is not on PATH — install.sh links nix-portable's static bwrap, or set RIG_BWRAP=/path/to/bwrap",
    ))
}

/// Hint when nix-portable bwrap cannot create a user namespace (Ubuntu 24.04 AppArmor).
pub fn format_bwrap_spawn_hint(stderr: &str) -> String {
    if !stderr
        .to_ascii_lowercase()
        .contains("setting up uid map: permission denied")
    {
        return String::new();
    }
    " AppArmor is blocking unprivileged user namespaces (Ubuntu 24.04+). \
     Run: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0"
        .to_string()
}

/// Writable per-session Nix store: an overlay of the shared store (lower) with
/// a session-private upper/work, the session store DB state bound at
/// `/nix/var/nix`, and the `nix` bin dir to prepend to `PATH`.
#[derive(Debug, Clone, Default)]
pub struct NixStoreMount {
    /// Shared store directory used as the overlay lower (`…/nix/store`).
    pub lower: String,
    /// Per-session overlay upper (host path).
    pub upper: String,
    /// Per-session overlay work dir (host path, same filesystem as `upper`).
    pub work: String,
    /// Per-session state dir, bound at `/nix/var/nix`.
    pub state: String,
    /// Extra PATH entry holding the runtime-provided `nix` (`/nix/store/…/bin`).
    pub nix_bin: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct BwrapOpts {
    pub root_store_path: String,
    pub home_dir: String,
    pub workdir_host_path: String,
    /// Guest path the host workdir is bound onto. `None` keeps
    /// [`GUEST_WORKDIR`]; a client path (the editor's `cwd`) puts the files
    /// where the client expects them.
    pub guest_workdir: Option<String>,
    pub command: Vec<String>,
    pub clear_env: Option<bool>,
    /// Extra variables to set inside the sandbox (values are literal), in order.
    pub env: Vec<(String, String)>,
    /// The session this process belongs to. Set, it joins the session's user
    /// and PID namespaces ([`crate::session_ns`]), so it sees the session's
    /// other processes and nothing else.
    pub session_id: Option<String>,
    /// A PID namespace of its own: a child of the session's when it joins one
    /// (services, so stopping one kills its whole tree).
    pub unshare_pid: bool,
    /// A SysV IPC namespace of its own. Set when the process joins no
    /// session namespace; a session's entries otherwise share the holder's.
    pub unshare_ipc: bool,
    /// `--new-session`: no controlling terminal to inject keystrokes into.
    /// Every process with pipes; a PTY needs its terminal for job control.
    pub new_session: bool,
    /// End with the runtime. Only for a process that joins no namespace of a
    /// session: what does ends with the session's holder, which ends with the
    /// runtime. The kernel sends this signal when the *thread* that spawned
    /// the process exits, and the runtime spawns from pool threads.
    pub die_with_parent: bool,
    /// Extra bwrap args inserted before the command (secretGuard socket bind).
    pub extra_args: Vec<String>,
    /// When set, `/nix/store` is a writable per-session overlay.
    pub nix_store: Option<NixStoreMount>,
    /// Leave the workspace's dev environment (variables, `PATH`, shellHook)
    /// out: secretGuard's privileged processes hold real secrets, and the
    /// workspace is the agent's to write (`NODE_OPTIONS`, `BASH_ENV`,
    /// `LD_LIBRARY_PATH`, … would run its code inside them). The dev-env
    /// evaluation itself takes none either.
    pub no_workspace_env: bool,
    /// Join this session's network namespace only (not its users or
    /// processes): secretGuard's privileged processes, which act for the
    /// session but must not be visible to it.
    pub net_session: Option<String>,
    /// `--unshare-net`: no network at all but its own loopback.
    pub unshare_net: bool,
    /// `(host, guest)` read-only binds mounted after the home and workdir (a
    /// personal home's artifacts, [`crate::homes::artifacts`]). Below `/run`
    /// they get a `/run` of their own.
    pub ro_binds: Vec<(String, String)>,
    /// `(host, guest)` binds mounted before `ro_binds` that keep what is
    /// mounted below the host directory, now and later (a personal home's
    /// session view, [`crate::homes::views`]).
    pub live_binds: Vec<(String, String)>,
    /// A held directory ([`held_dirs`]) bwrap binds the workdir from with
    /// `--bind-fd` instead of `workdir_host_path`. Set by
    /// [`bwrap_enter_args`] for a home mapping.
    pub workdir_fd: Option<i32>,
}

impl BwrapOpts {
    /// The fields every process in a session root takes from its filesystem:
    /// root store, home, workdir host path and guest workdir. Callers add the
    /// command, environment and flags this process needs.
    pub fn for_session(fs: &SessionFs, command: Vec<String>) -> Self {
        Self {
            root_store_path: fs.root_store_path.clone(),
            home_dir: fs.home_dir.clone(),
            workdir_host_path: fs.workdir_host_path.clone(),
            guest_workdir: Some(fs.guest_workdir().to_string()),
            command,
            ..Self::default()
        }
    }
}

/// Full `bwrap ...` argv for entering a session root.
pub fn bwrap_enter_args(opts: &BwrapOpts) -> Result<Vec<String>, RigError> {
    let guest_workdir = opts.guest_workdir.as_deref();
    if let Some(guest) = guest_workdir {
        if let Some(reason) =
            guest_workdir_error_for(guest, &opts.workdir_host_path, &opts.home_dir)
        {
            return Err(RigError::new(reason));
        }
        // Every spawn needs `/home/agent/workdir` to point at the client path,
        // and the home is a writable bind, so the link is a host-side fact.
        // bwrap's own `--symlink` cannot do this: what it creates inside the
        // home stays there, and the next spawn fails on the existing entry.
        let home = std::path::Path::new(&opts.home_dir);
        if !opts.home_dir.is_empty() && home.is_dir() {
            ensure_workdir_link(home, guest)?;
        }
    }
    refuse_kept_env_as_root()?;
    let bwrap = resolve_bwrap()?;
    // A root runtime never runs a session process as root: the helper drops
    // to the session's identity, and bwrap then runs unprivileged.
    let identity = crate::session_ns::identity_at(&opts.home_dir, &opts.workdir_host_path)?;
    let ns = match opts.session_id.as_deref() {
        Some(id) => crate::session_ns::session_namespace(id, &bwrap, identity)?,
        None => None,
    };
    // A process acting for a session outside its namespaces still reaches
    // only the session's network.
    let net =
        match (&ns, opts.net_session.as_deref()) {
            (None, Some(id)) if crate::session_net::enabled() => {
                crate::session_ns::session_namespace(id, &bwrap, identity)?;
                Some(crate::session_ns::session_net(id).ok_or_else(|| {
                    RigError::new(format!("session {id} has no network of its own"))
                })?)
            }
            _ => None,
        };
    // A home mapping: the host path lies in another session's home, whose
    // processes may swap a component for a symlink at any time. bwrap binds
    // the directory opened here by descriptor, never the path.
    let held;
    let opts = if opts
        .guest_workdir
        .as_deref()
        .is_some_and(is_inside_guest_home)
    {
        let fd = held_dirs::open_mapped(&opts.workdir_host_path, &opts.home_dir)?;
        held = BwrapOpts {
            workdir_fd: Some(fd),
            ..opts.clone()
        };
        &held
    } else {
        opts
    };
    let argv = if ns.is_some() {
        let opts = BwrapOpts {
            die_with_parent: false,
            ..opts.clone()
        };
        build_argv(&bwrap, bwrap_keep_host_env(), &opts)
    } else {
        // No session namespace to join: a namespace of its own, so it still
        // sees neither the runtime nor other sessions. On a root runtime it
        // gets no network either, unless it joins a session's: the pod's is
        // the runtime's own.
        build_argv(
            &bwrap,
            bwrap_keep_host_env(),
            &BwrapOpts {
                unshare_pid: true,
                unshare_ipc: true,
                unshare_net: opts.unshare_net || (crate::session_net::enabled() && net.is_none()),
                // A root runtime is its pod's first process: nothing outlives it.
                die_with_parent: opts.die_with_parent && !crate::session_net::enabled(),
                ..opts.clone()
            },
        )
    };
    let wrapped = crate::session_ns::wrap_net(argv.clone(), identity, ns, net);
    if wrapped.is_err() {
        held_dirs::release(&argv);
    }
    wrapped
}

/// Directories a bwrap argv binds by descriptor (`--bind-fd N`), opened by
/// the runtime so no path is looked up twice.
///
/// The descriptors are close-on-exec in the runtime, so no other child
/// inherits them. A spawn site lets its own bwrap child keep them
/// ([`held_dirs::inherit`], which clears close-on-exec after the fork) and
/// closes them once the child runs ([`held_dirs::release`]). A held
/// directory nobody spawned is closed after [`held_dirs::MAX_HOLD`].
pub mod held_dirs {
    use std::collections::HashMap;
    use std::os::fd::{AsRawFd as _, OwnedFd, RawFd};
    use std::path::Path;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use rig_core::core::error::RigError;

    /// How long an unreleased held directory stays open.
    pub const MAX_HOLD: Duration = Duration::from_secs(300);

    fn held() -> &'static Mutex<HashMap<RawFd, (OwnedFd, Instant)>> {
        static HELD: std::sync::OnceLock<Mutex<HashMap<RawFd, (OwnedFd, Instant)>>> =
            std::sync::OnceLock::new();
        HELD.get_or_init(Default::default)
    }

    /// Open the home-mapped workdir `host` of the session whose home is
    /// `home_dir` ([`super::home_workdir_error`] already passed): beneath the
    /// sessions directory (`<data>/sessions`, which no session reaches) or
    /// the persistent workdirs (`<data>/workdirs`, whose entries no session
    /// can replace) by descriptor, with no symlink followed anywhere
    /// ([`crate::beneath::Root::open_at`]), so a link `H` planted fails the
    /// open instead of moving it. Answers the held descriptor.
    pub fn open_mapped(host: &str, home_dir: &str) -> Result<RawFd, RigError> {
        let fd = open_mapped_fd(host, home_dir)?;
        let raw = fd.as_raw_fd();
        let mut all = held().lock().expect("held dirs");
        all.retain(|_, (_, at)| at.elapsed() < MAX_HOLD);
        all.insert(raw, (fd, Instant::now()));
        Ok(raw)
    }

    /// [`open_mapped`], owned by the caller instead of held for a spawn.
    pub fn open_mapped_fd(host: &str, home_dir: &str) -> Result<OwnedFd, RigError> {
        let (_, sessions) = super::mapping_sessions_dir(home_dir)
            .ok_or_else(|| RigError::new("a home-mapped workdir needs a session home"))?;
        let workdirs = super::shared_workdirs_dir(sessions);
        let (root, below) = [Some(sessions), workdirs.as_deref()]
            .into_iter()
            .flatten()
            .find_map(|root| Some((root, Path::new(host).strip_prefix(root).ok()?)))
            .ok_or_else(|| RigError::new(format!("{host} is not inside another session's home")))?;
        let refused = |e: std::io::Error| {
            RigError::new(format!(
                "cannot open the mapped workdir {host} without following a link: {e}"
            ))
        };
        let root = crate::beneath::Root::open(root).map_err(refused)?;
        root.open_dir(below).map_err(refused)
    }

    /// The held descriptors `argv` binds (`--bind-fd N`).
    pub fn in_argv(argv: &[String]) -> Vec<RawFd> {
        argv.windows(2)
            .filter(|w| w[0] == "--bind-fd")
            .filter_map(|w| w[1].parse().ok())
            .collect()
    }

    /// Let the child `command` spawns keep the descriptors `argv` binds.
    pub fn inherit(command: &mut std::process::Command, argv: &[String]) {
        use std::os::unix::process::CommandExt as _;
        let fds = in_argv(argv);
        if fds.is_empty() {
            return;
        }
        // SAFETY: only fcntl, which is async-signal-safe, runs in the child.
        unsafe {
            command.pre_exec(move || clear_cloexec(&fds));
        }
    }

    /// [`inherit`] for a tokio command.
    pub fn inherit_tokio(command: &mut tokio::process::Command, argv: &[String]) {
        let fds = in_argv(argv);
        if fds.is_empty() {
            return;
        }
        // SAFETY: as in `inherit`.
        unsafe {
            command.pre_exec(move || clear_cloexec(&fds));
        }
    }

    fn clear_cloexec(fds: &[RawFd]) -> std::io::Result<()> {
        for fd in fds {
            // SAFETY: fcntl on a descriptor number; failure is reported.
            let flags = unsafe { libc::fcntl(*fd, libc::F_GETFD) };
            if flags < 0
                || unsafe { libc::fcntl(*fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } < 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    /// Close the descriptors `argv` binds: its child has them, or it never
    /// ran.
    pub fn release(argv: &[String]) {
        let mut all = held().lock().expect("held dirs");
        for fd in in_argv(argv) {
            all.remove(&fd);
        }
    }

    /// Whether `fd` is held right now (tests).
    pub fn is_held(fd: RawFd) -> bool {
        held().lock().expect("held dirs").contains_key(&fd)
    }
}

/// Start `session_id`'s holder (its user, PID, IPC and network namespaces)
/// when it has none, as the first entry would. The runtime needs the
/// session's network before the entry's argv is built when it serves
/// something there (a home's runtime API).
pub fn ensure_session_namespace(fs: &SessionFs, session_id: &str) -> Result<(), RigError> {
    let bwrap = resolve_bwrap()?;
    let identity = crate::session_ns::identity_at(&fs.home_dir, &fs.workdir_host_path)?;
    crate::session_ns::session_namespace(session_id, &bwrap, identity)?;
    Ok(())
}

/// Point `$HOME/workdir` at the guest path for a session whose workdir is bound
/// somewhere else.
///
/// The link only has to resolve *inside* the sandbox, where the guest path is
/// bound, so an absolute target is right. Creating it once, idempotently, keeps
/// it independent of bwrap's version and of mount order.
///
/// `guest_workdir == GUEST_WORKDIR` keeps the default layout: a real directory
/// the workdir host path is bound onto, with no link. So does a home mapping
/// below it (`/home/agent/workdir/<rel>`): a link there would point into itself.
pub fn ensure_workdir_link(
    home_dir: &std::path::Path,
    guest_workdir: &str,
) -> Result<(), RigError> {
    if guest_workdir == GUEST_WORKDIR || is_below_guest_workdir(guest_workdir) {
        return Ok(());
    }
    let link = home_dir.join("workdir");
    let context = format!("cannot point {} at {guest_workdir}", link.display());
    match std::fs::read_link(&link) {
        Ok(target) if target == std::path::Path::new(guest_workdir) => return Ok(()),
        Ok(_) => {
            std::fs::remove_file(&link).map_err(|e| RigError::new(format!("{context}: {e}")))?
        }
        // Not a link: the default layout's empty placeholder (or an agent file
        // that put something there). The mount owns this name.
        Err(_) => match std::fs::symlink_metadata(&link) {
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&link)
                .map_err(|e| RigError::new(format!("{context}: {e}")))?,
            Ok(_) => {
                std::fs::remove_file(&link).map_err(|e| RigError::new(format!("{context}: {e}")))?
            }
            Err(_) => {}
        },
    }
    std::os::unix::fs::symlink(guest_workdir, &link)
        .map_err(|e| RigError::new(format!("{context}: {e}")))
}

fn build_argv(bwrap: &str, keep_host_env: bool, opts: &BwrapOpts) -> Vec<String> {
    let clear_env = opts.clear_env.unwrap_or(true) && !keep_host_env;
    let guest_workdir = opts
        .guest_workdir
        .clone()
        .unwrap_or_else(|| GUEST_WORKDIR.to_string());
    let overlay = host_command_overlay(&opts.command, Some(&opts.root_store_path));
    let mut command: Vec<String> = if overlay.len() == 3 {
        std::iter::once(overlay[1].clone())
            .chain(opts.command.iter().skip(1).cloned())
            .collect()
    } else {
        opts.command.clone()
    };
    for part in command.iter_mut() {
        if let Some(rest) = part.strip_prefix("./") {
            *part = format!("{GUEST_HOME}/{rest}");
        }
    }
    // The workspace's dev environment (`dev_env`), recorded beside the home.
    let dev_env = if opts.no_workspace_env {
        None
    } else {
        crate::dev_env::load(&opts.home_dir)
    };
    // Its `PATH` comes first, so a bare agent command could resolve to a
    // devshell's binary of the same name: name the root's own instead.
    if dev_env.is_some() {
        if let Some(first) = command.first_mut() {
            if !first.contains('/')
                && Path::new(&opts.root_store_path)
                    .join("bin")
                    .join(first.as_str())
                    .exists()
            {
                *first = format!("/bin/{first}");
            }
        }
    }
    // secret-guard wraps privileged processes that hold real secrets; a
    // workspace the agent can edit must not run code inside them.
    let guarded = !opts.extra_args.is_empty();
    let hook = dev_env
        .as_ref()
        .filter(|env| env.shell_hook.is_some() && !guarded)
        .and_then(|_| crate::dev_env::hook_file(Path::new(&opts.home_dir)))
        .filter(|file| file.is_file())
        .filter(|_| Path::new(&opts.root_store_path).join("bin/bash").exists());
    if hook.is_some() && !command.is_empty() {
        // Output goes to stderr and stdin stays untouched, so a harness that
        // speaks over stdio keeps a clean channel.
        let mut wrapped = vec![
            "/bin/bash".to_string(),
            "-c".to_string(),
            format!(". {DEV_ENV_HOOK} >&2 </dev/null || true; exec \"$@\""),
            "rig-dev-env".to_string(),
        ];
        wrapped.append(&mut command);
        command = wrapped;
    }

    let mut argv: Vec<String> = Vec::new();
    argv.push(bwrap.to_string());
    if clear_env {
        argv.push("--clearenv".to_string());
    }
    if opts.unshare_ipc {
        argv.push("--unshare-ipc".to_string());
    }
    if opts.unshare_pid {
        argv.push("--unshare-pid".to_string());
    }
    if opts.unshare_net {
        argv.push("--unshare-net".to_string());
    }
    if opts.new_session {
        argv.push("--new-session".to_string());
    }
    if opts.die_with_parent {
        argv.push("--die-with-parent".to_string());
    }
    // No capability, not even in the sandbox's own user namespace.
    argv.push("--cap-drop".to_string());
    argv.push("ALL".to_string());
    argv.push("--ro-bind".to_string());
    argv.push(opts.root_store_path.clone());
    argv.push("/".to_string());
    argv.extend(host_resolver_binds());
    for (file, guest) in crate::session_ns::user_files(
        &opts.root_store_path,
        &opts.home_dir,
        &opts.workdir_host_path,
    )
    .into_iter()
    .flatten()
    {
        argv.push("--ro-bind".to_string());
        argv.push(file.to_string_lossy().into_owned());
        argv.push(guest.to_string());
    }
    for value in ["/home", GUEST_HOME] {
        argv.push("--dir".to_string());
        argv.push(value.to_string());
    }
    argv.push("--tmpfs".to_string());
    argv.push("/tmp".to_string());
    if let Some(file) = &hook {
        argv.push("--ro-bind".to_string());
        argv.push(file.to_string_lossy().into_owned());
        argv.push(DEV_ENV_HOOK.to_string());
    }
    match &opts.nix_store {
        Some(m) => {
            for value in ["/dev", "/proc"] {
                argv.push("--dir".to_string());
                argv.push(value.to_string());
            }
            // `/nix` must be writable: the session root carries `/nix/store` as
            // a read-only directory, so a plain `--dir /nix` leaves the parent
            // read-only and bwrap cannot create `/nix/var/nix` (EROFS). A tmpfs
            // gives the overlay mount point and the state dir a writable parent.
            argv.push("--tmpfs".to_string());
            argv.push("/nix".to_string());
            // Writable per-session store: overlay the shared store (lower) with
            // a session-private upper so `nix` builds/substitutes copy-up.
            argv.push("--overlay-src".to_string());
            argv.push(m.lower.clone());
            argv.push("--overlay".to_string());
            argv.push(m.upper.clone());
            argv.push(m.work.clone());
            argv.push("/nix/store".to_string());
            // Writable store state (DB seeded from the shared store).
            argv.push("--dir".to_string());
            argv.push("/nix/var/nix".to_string());
            argv.push("--bind".to_string());
            argv.push(m.state.clone());
            argv.push("/nix/var/nix".to_string());
        }
        None => {
            for value in ["/dev", "/proc", "/nix", "/nix/store"] {
                argv.push("--dir".to_string());
                argv.push(value.to_string());
            }
            argv.extend(nix_store_bind(&opts.root_store_path));
        }
    }
    push_workdir_mounts(&mut argv, &guest_workdir, opts);
    for (host, guest) in &opts.live_binds {
        argv.push("--bind".to_string());
        argv.push(host.clone());
        argv.push(guest.clone());
    }
    // The root's `/run` is an empty directory of the read-only store: what is
    // mounted below it needs a place that can hold a mount point.
    if opts.ro_binds.iter().any(|(_, g)| g.starts_with("/run/")) {
        argv.push("--tmpfs".to_string());
        argv.push("/run".to_string());
    }
    for (host, guest) in &opts.ro_binds {
        argv.push("--ro-bind".to_string());
        argv.push(host.clone());
        argv.push(guest.clone());
    }
    for value in ["/dev", "/proc"] {
        argv.push(if value == "/dev" { "--dev" } else { "--proc" }.to_string());
        argv.push(value.to_string());
    }
    argv.push("--chdir".to_string());
    argv.push(guest_workdir.to_string());
    let mut setenv = |key: &str, value: &str| {
        argv.push("--setenv".to_string());
        argv.push(key.to_string());
        argv.push(value.to_string());
    };
    // The workspace's variables first; everything the runtime owns follows
    // and wins.
    let dev_path = dev_env.as_ref().and_then(|env| {
        for (key, value) in &env.vars {
            // Set below by the runtime, or never taken from a workspace.
            const OWNED: [&str; 9] = [
                "PATH",
                "HOME",
                "TMPDIR",
                "TERM",
                "XDG_CACHE_HOME",
                "XDG_STATE_HOME",
                "XDG_DATA_HOME",
                "LD_PRELOAD",
                "LD_AUDIT",
            ];
            if !OWNED.contains(&key.as_str()) {
                setenv(key, value);
            }
        }
        env.vars.get("PATH").cloned()
    });
    setenv("HOME", GUEST_HOME);
    let mut path = match dev_path {
        Some(dev) if !dev.is_empty() => format!("{dev}:/bin:/usr/bin"),
        _ => "/bin:/usr/bin".to_string(),
    };
    if let Some(bin) = opts.nix_store.as_ref().and_then(|m| m.nix_bin.as_deref()) {
        path.push(':');
        path.push_str(bin);
    }
    setenv("PATH", &path);
    setenv("TMPDIR", "/tmp");
    setenv("XDG_CACHE_HOME", &format!("{GUEST_HOME}/.cache"));
    setenv("XDG_STATE_HOME", &format!("{GUEST_HOME}/.local/state"));
    setenv("XDG_DATA_HOME", &format!("{GUEST_HOME}/.local/share"));
    for (key, value) in session_tls_env() {
        setenv(key, value);
    }
    if clear_env {
        let term =
            rig_core::core::env::var("TERM").unwrap_or_else(|_| "xterm-256color".to_string());
        setenv("TERM", &term);
    }
    for (key, value) in &opts.env {
        setenv(key, value);
    }
    argv.extend(opts.extra_args.iter().cloned());
    argv.extend(overlay);
    argv.extend(command);
    argv
}

/// Mount the session home and the host workdir.
///
/// The session root is read-only, so a directory that does not already exist in
/// it cannot be created. When the workdir sits at a path the root does not have
/// (the editor's `cwd`, e.g. `/home/wito/Projects/foo`) the first component is
/// replaced with a writable tmpfs and the rest is created inside it. The agent
/// home is rebuilt under that tmpfs so `/home/agent` still exists.
///
/// `guest_workdir == GUEST_WORKDIR` keeps the original layout, where the workdir
/// is a real directory inside the home. Any other path becomes a bind, and
/// `$HOME/workdir` is a link to it that [`ensure_workdir_link`] already put in
/// place, so layers and `CI_PROJECT_DIR` keep resolving.
fn push_workdir_mounts(argv: &mut Vec<String>, guest_workdir: &str, opts: &BwrapOpts) {
    fn dir(argv: &mut Vec<String>, value: &str) {
        argv.push("--dir".to_string());
        argv.push(value.to_string());
    }
    fn mount(argv: &mut Vec<String>, flag: &str, source: &str, dest: &str) {
        argv.push(flag.to_string());
        argv.push(source.to_string());
        argv.push(dest.to_string());
    }

    if guest_workdir == GUEST_WORKDIR {
        mount(argv, "--bind", &opts.home_dir, GUEST_HOME);
        dir(argv, GUEST_WORKDIR);
        mount(argv, "--bind", &opts.workdir_host_path, GUEST_WORKDIR);
        return;
    }

    let segments: Vec<&str> = guest_workdir
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    // Replace the top-level ancestor with a tmpfs so the client path can be
    // created. For a path under /home that ancestor is /home itself, which also
    // carries the agent home.
    let top = format!("/{}", segments[0]);
    argv.push("--tmpfs".to_string());
    argv.push(top.clone());
    if top == "/home" {
        dir(argv, "/home/agent");
    }
    mount(argv, "--bind", &opts.home_dir, GUEST_HOME);
    // A home mapping (`/home/agent/.t3/…`): its first component is not an
    // entry of this session's home, so a tmpfs there keeps the ancestors out
    // of the home on disk and the bind lands over the home bind.
    let home_top =
        is_inside_guest_home(guest_workdir).then(|| format!("{GUEST_HOME}/{}", segments[2]));
    if let Some(home_top) = &home_top {
        if home_top != guest_workdir {
            argv.push("--tmpfs".to_string());
            argv.push(home_top.clone());
        }
    }

    // Create every ancestor of the workdir, then bind the host directory onto
    // the last segment.
    let mut current = String::new();
    for segment in &segments[..segments.len() - 1] {
        current.push('/');
        current.push_str(segment);
        // Already created by the tmpfs and the home bind above.
        if current == top || current == "/home/agent" || home_top.as_ref() == Some(&current) {
            continue;
        }
        dir(argv, &current);
    }
    match opts.workdir_fd {
        Some(fd) => mount(argv, "--bind-fd", &fd.to_string(), guest_workdir),
        None => mount(argv, "--bind", &opts.workdir_host_path, guest_workdir),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_environment_reaches_every_process_under_the_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin/opencode"), "").unwrap();
        std::fs::write(root.join("bin/bash"), "").unwrap();
        let session = dir.path().join("sessions/s1");
        let home = session.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let env = crate::dev_env::DevEnv {
            kind: Some(crate::dev_env::Kind::Flake),
            fingerprint: "f".into(),
            vars: [
                ("PATH".to_string(), "/nix/store/x-cargo/bin".to_string()),
                ("RUST_SRC".to_string(), "/src".to_string()),
                ("HOME".to_string(), "/homeless".to_string()),
            ]
            .into_iter()
            .collect(),
            shell_hook: Some("export HOOKED=1".into()),
        };
        std::fs::write(
            session.join("dev-env.json"),
            serde_json::to_vec(&env).unwrap(),
        )
        .unwrap();
        std::fs::write(session.join("dev-env-hook.sh"), "export HOOKED=1").unwrap();
        let opts = BwrapOpts {
            root_store_path: root.to_string_lossy().into_owned(),
            home_dir: home.to_string_lossy().into_owned(),
            workdir_host_path: "/host/project".into(),
            command: vec!["opencode".into(), "acp".into()],
            env: vec![("RUST_SRC".into(), "/layer".into())],
            ..Default::default()
        };
        // `build_argv`, not `bwrap_enter_args`: the argv is what matters, and CI
        // has no bwrap on PATH.
        // A privileged process gets none of it: no variable, no PATH, no hook.
        let privileged = build_argv(
            "/bwrap",
            false,
            &BwrapOpts {
                no_workspace_env: true,
                ..opts.clone()
            },
        )
        .join(" ");
        assert!(!privileged.contains("x-cargo"), "{privileged}");
        assert!(
            !privileged.contains("--setenv RUST_SRC /src"),
            "{privileged}"
        );
        assert!(!privileged.contains("dev-env-hook"), "{privileged}");
        let argv = build_argv("/bwrap", false, &opts);
        let joined = argv.join(" ");
        assert!(
            joined.contains("--setenv PATH /nix/store/x-cargo/bin:/bin:/usr/bin"),
            "{joined}"
        );
        // The runtime's HOME and a layer's value win over the workspace's.
        assert!(!joined.contains("/homeless"), "{joined}");
        let workspace = joined.find("--setenv RUST_SRC /src").unwrap();
        let layer = joined.find("--setenv RUST_SRC /layer").unwrap();
        assert!(workspace < layer);
        // The hook runs from a read-only bind, then the agent's own binary.
        assert!(
            joined.contains(&format!("dev-env-hook.sh {DEV_ENV_HOOK}")),
            "{joined}"
        );
        assert!(
            joined.ends_with("rig-dev-env /bin/opencode acp"),
            "{joined}"
        );

        // Under secret-guard the hook is not run in a privileged process.
        let guarded = build_argv(
            "/bwrap",
            false,
            &BwrapOpts {
                extra_args: vec!["--bind".into(), "/s.sock".into(), "/s.sock".into()],
                ..opts
            },
        )
        .join(" ");
        assert!(!guarded.contains(DEV_ENV_HOOK), "{guarded}");
        assert!(guarded.ends_with("/bin/opencode acp"), "{guarded}");
    }

    fn session() -> BwrapOpts {
        BwrapOpts {
            root_store_path: "/nix/store/abc-root".into(),
            home_dir: "/data/sessions/s1/home".into(),
            workdir_host_path: "/host/project".into(),
            command: vec!["/bin/bash".into(), "-i".into()],
            ..Default::default()
        }
    }

    /// Mirrors the TS `BINDS` fixture (without the leading binary/clearenv).
    fn binds() -> Vec<String> {
        let mut expected = vec![
            "--cap-drop".to_string(),
            "ALL".to_string(),
            "--ro-bind".to_string(),
            "/nix/store/abc-root".to_string(),
            "/".to_string(),
        ];
        expected.extend(host_resolver_binds());
        for value in ["/home", "/home/agent"] {
            expected.push("--dir".into());
            expected.push(value.into());
        }
        expected.push("--tmpfs".into());
        expected.push("/tmp".into());
        for value in ["/dev", "/proc", "/nix", "/nix/store"] {
            expected.push("--dir".into());
            expected.push(value.into());
        }
        expected.extend(nix_store_bind("/nix/store/abc-root"));
        expected.extend(
            [
                "--bind",
                "/data/sessions/s1/home",
                "/home/agent",
                "--dir",
                "/home/agent/workdir",
                "--bind",
                "/host/project",
                "/home/agent/workdir",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--chdir",
                "/home/agent/workdir",
                "--setenv",
                "HOME",
                "/home/agent",
                "--setenv",
                "PATH",
                "/bin:/usr/bin",
                "--setenv",
                "TMPDIR",
                "/tmp",
                "--setenv",
                "XDG_CACHE_HOME",
                "/home/agent/.cache",
                "--setenv",
                "XDG_STATE_HOME",
                "/home/agent/.local/state",
                "--setenv",
                "XDG_DATA_HOME",
                "/home/agent/.local/share",
            ]
            .map(String::from),
        );
        for (key, value) in session_tls_env() {
            expected.extend(["--setenv".to_string(), key.to_string(), value.to_string()]);
        }
        expected
    }

    fn overlay() -> Vec<String> {
        host_command_overlay(&["/bin/bash".to_string()], None)
    }

    /// A client path the session root does not contain: `/home` becomes a
    /// writable tmpfs, every ancestor is created, and the host workdir is bound
    /// at the client path with `/home/agent/workdir` symlinked to it.
    #[test]
    fn binds_a_client_workdir_at_its_own_path() {
        let opts = BwrapOpts {
            guest_workdir: Some("/home/wito/Projects/foo".into()),
            ..session()
        };
        let argv = build_argv("/bwrap", false, &opts);

        let tail: Vec<String> = [
            "--tmpfs",
            "/home",
            "--dir",
            "/home/agent",
            "--bind",
            "/data/sessions/s1/home",
            "/home/agent",
            "--dir",
            "/home/wito",
            "--dir",
            "/home/wito/Projects",
            "--bind",
            "/host/project",
            "/home/wito/Projects/foo",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--chdir",
            "/home/wito/Projects/foo",
        ]
        .map(String::from)
        .to_vec();
        assert!(
            argv.windows(tail.len())
                .any(|window| window == tail.as_slice()),
            "{argv:?}"
        );
        // Neither the default layout's `--dir /home/agent/workdir` nor a
        // `--symlink` appear: the link is a host-side fact the mount relies on.
        assert!(!argv
            .windows(2)
            .any(|w| w[0] == "--dir" && w[1] == "/home/agent/workdir"));
    }

    #[test]
    fn binds_a_client_workdir_outside_home() {
        let opts = BwrapOpts {
            guest_workdir: Some("/srv/app/nested".into()),
            ..session()
        };
        let argv = build_argv("/bwrap", false, &opts);
        let tail: Vec<String> = [
            "--tmpfs",
            "/srv",
            "--bind",
            "/data/sessions/s1/home",
            "/home/agent",
            "--dir",
            "/srv/app",
            "--bind",
            "/host/project",
            "/srv/app/nested",
            "--dev",
            "/dev",
        ]
        .map(String::from)
        .to_vec();
        assert!(
            argv.windows(tail.len())
                .any(|window| window == tail.as_slice()),
            "{argv:?}"
        );
        // Only the client path's top-level ancestor becomes a tmpfs.
        assert!(argv.windows(2).any(|w| w[0] == "--tmpfs" && w[1] == "/srv"));
        assert!(!argv
            .windows(2)
            .any(|w| w[0] == "--tmpfs" && w[1] == "/home"));
    }

    #[test]
    fn the_default_layout_is_unchanged() {
        let argv = build_argv("/bwrap", false, &session());
        assert!(argv
            .windows(3)
            .any(|w| w == ["--bind", "/host/project", "/home/agent/workdir"]));
        assert!(!argv
            .windows(2)
            .any(|w| w[0] == "--tmpfs" && w[1] == "/home"));
        assert!(!argv.iter().any(|arg| arg == "--symlink"));
        assert!(argv
            .windows(2)
            .any(|w| w[0] == "--chdir" && w[1] == "/home/agent/workdir"));
    }

    /// Read-only binds land after the home bind, so one inside the home is not
    /// hidden by it, and one below `/run` finds a `/run` that can hold it.
    #[test]
    fn read_only_binds_follow_the_home() {
        let mut opts = session();
        opts.ro_binds = vec![(
            "/data/cache/artifacts/tool".into(),
            "/run/rig/artifacts/tool".into(),
        )];
        let argv = build_argv("/bwrap", false, &opts);
        let home = argv
            .windows(3)
            .position(|w| w == ["--bind", "/data/sessions/s1/home", "/home/agent"])
            .expect("home bind");
        let cache = argv
            .windows(3)
            .position(|w| {
                w == [
                    "--ro-bind",
                    "/data/cache/artifacts/tool",
                    "/run/rig/artifacts/tool",
                ]
            })
            .expect("cache bind");
        assert!(cache > home);
        let run = argv.windows(2).position(|w| w == ["--tmpfs", "/run"]);
        assert!(run.is_some_and(|run| run < cache));
    }

    /// Whether this machine can create a bubblewrap namespace at all.
    fn bwrap_works() -> bool {
        let Ok(bwrap) = resolve_bwrap() else {
            return false;
        };
        std::process::Command::new(bwrap)
            .args(["--ro-bind", "/", "/", "/bin/sh", "-c", "true"])
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    /// Find `/nix/store/*<marker>*/<relative>` for the sandbox test.
    fn store_path(marker: &str, relative: &str) -> Option<String> {
        let entries = std::fs::read_dir("/nix/store").ok()?;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.contains(marker) {
                continue;
            }
            let candidate = entry.path().join(relative);
            if candidate.is_file() || candidate.is_dir() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
        None
    }

    /// The directories of a session root, and the resolver placeholders a real
    /// one has: bwrap cannot create a bind target in a read-only parent.
    fn session_root(root: &Path) {
        for path in ["home/agent", "nix/store", "tmp", "dev", "proc", "etc"] {
            std::fs::create_dir_all(root.join(path)).unwrap();
        }
        for path in ["etc/resolv.conf", "etc/hosts"] {
            std::fs::write(root.join(path), "").unwrap();
        }
    }

    /// End to end against the real binary. The root only carries the
    /// directories a session root has, and the client path is one the root does
    /// not contain, which is the case that needs the tmpfs.
    #[test]
    fn a_client_workdir_is_mounted_at_its_own_path() {
        let Some(shell) = store_path("-bash-", "bin/bash") else {
            return;
        };
        let Some(coreutils) = store_path("-coreutils-", "bin") else {
            return;
        };
        if !bwrap_works() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("root");
        session_root(&root);
        let home = dir.path().join("home");
        let work = dir.path().join("workdir");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("hello.txt"), "hi\n").unwrap();

        let argv = bwrap_enter_args(&BwrapOpts {
            root_store_path: root.to_string_lossy().into_owned(),
            home_dir: home.to_string_lossy().into_owned(),
            workdir_host_path: work.to_string_lossy().into_owned(),
            guest_workdir: Some("/home/dev/project".to_string()),
            env: vec![("PATH".to_string(), format!("{coreutils}:/bin:/usr/bin"))],
            command: vec![
                shell,
                "-c".to_string(),
                "pwd; cat ./hello.txt; readlink /home/agent/workdir; \
                 touch \"$HOME/marker\" && echo home-ok"
                    .to_string(),
            ],
            ..Default::default()
        })
        .expect("argv");

        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .expect("run bwrap");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines[0], "/home/dev/project", "{stdout}");
        assert_eq!(lines[1], "hi", "{stdout}");
        assert_eq!(lines[2], "/home/dev/project", "{stdout}");
        assert_eq!(lines[3], "home-ok", "{stdout}");
        assert!(home.join("marker").exists(), "the home bind is writable");

        // A second spawn must work. The link used to be created by bwrap's own
        // `--symlink`, which writes it into the writable home, so every later
        // spawn failed with "destination exists and is not a symlink".
        let again = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .expect("run bwrap again");
        assert!(
            again.status.success(),
            "{}",
            String::from_utf8_lossy(&again.stderr)
        );
        assert!(!root.join("home/dev").exists(), "the root is untouched");
    }

    /// `<dir>/sessions/{thread,h1}/home`, with `.t3/worktrees/p/t1` in the
    /// home session's home: the layout a home mapping binds.
    fn mapped_layout(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let sessions = std::fs::canonicalize(dir).unwrap().join("sessions");
        let own = sessions.join("thread/home");
        let home = sessions.join("h1/home");
        let worktree = home.join(".t3/worktrees/p/t1");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        (own, home, worktree)
    }

    const MAPPED_GUEST: &str = "/home/agent/.t3/worktrees/p/t1";

    /// The walk refuses a symlink at any component, also one that points
    /// back inside the same home.
    #[test]
    fn a_held_directory_is_opened_without_following_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (own, home, worktree) = mapped_layout(dir.path());
        let own = own.to_string_lossy().into_owned();
        let fd = held_dirs::open_mapped(&worktree.to_string_lossy(), &own).expect("opens");
        assert!(held_dirs::is_held(fd));
        held_dirs::release(&["--bind-fd".to_string(), fd.to_string()]);
        // A refused sandbox lets go of it too.
        let fd = held_dirs::open_mapped(&worktree.to_string_lossy(), &own).expect("opens");
        let refused = [
            "bwrap",
            "--bind-fd",
            &fd.to_string(),
            "--setenv",
            "K",
            "a\0b",
        ];
        assert!(sandbox_command(&refused.map(String::from)).is_err());
        assert!(!held_dirs::is_held(fd));
        std::os::unix::fs::symlink(home.join(".t3/worktrees/p"), home.join("link")).unwrap();
        let through = home.join("link/t1");
        assert!(held_dirs::open_mapped(&through.to_string_lossy(), &own).is_err());
        let outside = dir.path().join("elsewhere");
        assert!(held_dirs::open_mapped(&outside.to_string_lossy(), &own).is_err());
    }

    #[test]
    fn a_home_mapping_may_sit_inside_the_agent_home() {
        let dir = tempfile::tempdir().unwrap();
        let (own, home, worktree) = mapped_layout(dir.path());
        let own = own.to_string_lossy().into_owned();
        let check = |guest: &str, host: &Path| {
            guest_workdir_error_for(guest, &host.to_string_lossy(), &own)
        };
        assert_eq!(check(MAPPED_GUEST, &worktree), None);
        // Still refused without a mapping, and for a host path that is not the
        // same place in another session's home.
        assert!(guest_workdir_error(MAPPED_GUEST).is_some());
        assert!(
            check(MAPPED_GUEST, dir.path()).is_some(),
            "outside any home"
        );
        assert!(
            check("/home/agent/.t3/worktrees/p/t2", &worktree).is_some(),
            "other rel"
        );
        std::fs::create_dir_all(Path::new(&own).join("x")).unwrap();
        assert!(
            check("/home/agent/x", &Path::new(&own).join("x")).is_some(),
            "its own home"
        );
        assert!(
            check("/home/agent/.t3/../x", &worktree).is_some(),
            "dot-dot"
        );
        // `~/workdir` is a mount of the home's persistent workdir, so a path
        // below it maps there and never into the empty mount point.
        let workdirs = std::fs::canonicalize(dir.path()).unwrap().join("workdirs");
        std::fs::create_dir_all(home.join("workdir/x")).unwrap();
        std::fs::create_dir_all(workdirs.join("h1/x/y")).unwrap();
        assert!(
            check("/home/agent/workdir/x", &home.join("workdir/x")).is_some(),
            "the mount point"
        );
        let project = workdirs.join("h1/x");
        assert_eq!(check("/home/agent/workdir/x", &project), None);
        assert_eq!(check("/home/agent/workdir/x/y", &project.join("y")), None);
        for (guest, host, why) in [
            ("/home/agent/workdir/y", project.clone(), "other rel"),
            (
                "/home/agent/workdir/x",
                workdirs.join("h1"),
                "the whole workdir",
            ),
            ("/home/agent/x", project.clone(), "outside ~/workdir"),
            ("/home/agent/workdir/../x", project.clone(), "dot-dot"),
            (
                "/home/agent/workdir/h1",
                workdirs.join("h1"),
                "a workdir's name",
            ),
        ] {
            assert!(check(guest, &host).is_some(), "{why}");
        }
        let fd = held_dirs::open_mapped(&project.to_string_lossy(), &own).expect("opens");
        held_dirs::release(&["--bind-fd".to_string(), fd.to_string()]);
        std::os::unix::fs::symlink(&own, workdirs.join("h1/link")).unwrap();
        let link = workdirs.join("h1/link");
        assert_eq!(check("/home/agent/workdir/link", &link), None);
        assert!(held_dirs::open_mapped(&link.to_string_lossy(), &own).is_err());
        // `~/workdir` stays a directory of the thread's own home.
        ensure_workdir_link(Path::new(&own), "/home/agent/workdir/x").unwrap();
        assert!(!Path::new(&own).join("workdir").is_symlink());
        // The check never looks at the files: a symlink the home session put
        // in the path passes it, and the descriptor walk every spawn makes
        // refuses it, whatever it points at.
        std::fs::create_dir_all(dir.path().join("secret")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret"), home.join(".t3/link")).unwrap();
        let link = home.join(".t3/link");
        assert_eq!(check("/home/agent/.t3/link", &link), None);
        assert!(held_dirs::open_mapped(&link.to_string_lossy(), &own).is_err());
        // Building the argv resolves bwrap first; without one (CI's test
        // runner) it fails on that instead of on the link.
        if resolve_bwrap().is_ok() {
            let err = bwrap_enter_args(&BwrapOpts {
                home_dir: own.clone(),
                workdir_host_path: link.to_string_lossy().into_owned(),
                guest_workdir: Some("/home/agent/.t3/link".into()),
                command: vec!["/bin/true".into()],
                ..Default::default()
            })
            .expect_err("a link in the mapping");
            assert!(
                err.message.contains("without following a link"),
                "{}",
                err.message
            );
        }
        // The default layout is unaffected.
        assert_eq!(guest_workdir_error_for(GUEST_WORKDIR, "/any", &own), None);
    }

    #[test]
    fn a_home_mapping_mounts_over_the_home_bind() {
        let opts = BwrapOpts {
            guest_workdir: Some(MAPPED_GUEST.into()),
            workdir_host_path: "/data/sessions/h/home/.t3/worktrees/p/t1".into(),
            ..session()
        };
        let argv = build_argv("/bwrap", false, &opts);
        let tail: Vec<String> = [
            "--tmpfs",
            "/home",
            "--dir",
            "/home/agent",
            "--bind",
            "/data/sessions/s1/home",
            "/home/agent",
            "--tmpfs",
            "/home/agent/.t3",
            "--dir",
            "/home/agent/.t3/worktrees",
            "--dir",
            "/home/agent/.t3/worktrees/p",
            "--bind",
            "/data/sessions/h/home/.t3/worktrees/p/t1",
            MAPPED_GUEST,
            "--dev",
            "/dev",
        ]
        .map(String::from)
        .to_vec();
        assert!(
            argv.windows(tail.len())
                .any(|window| window == tail.as_slice()),
            "{argv:?}"
        );
    }

    /// A project below the home's `~/workdir` shows up at the same path in
    /// the thread, over a `workdir` that holds nothing else.
    #[test]
    fn a_project_below_the_homes_workdir_is_mounted_at_its_path() {
        let Some(shell) = store_path("-bash-", "bin/bash") else {
            return;
        };
        let Some(coreutils) = store_path("-coreutils-", "bin") else {
            return;
        };
        if !bwrap_works() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("root");
        session_root(&root);
        let (own, _, _) = mapped_layout(dir.path());
        let workdir = std::fs::canonicalize(dir.path())
            .unwrap()
            .join("workdirs/h1");
        let project = workdir.join("group/test");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(workdir.join("sibling"), "").unwrap();
        let opts = BwrapOpts {
            root_store_path: root.to_string_lossy().into_owned(),
            home_dir: own.to_string_lossy().into_owned(),
            workdir_host_path: project.to_string_lossy().into_owned(),
            guest_workdir: Some("/home/agent/workdir/group/test".to_string()),
            env: vec![("PATH".to_string(), format!("{coreutils}:/bin:/usr/bin"))],
            command: vec![
                shell,
                "-c".to_string(),
                "pwd; ls \"$HOME/workdir\"; echo hi > edited".to_string(),
            ],
            ..Default::default()
        };
        // Twice: what the first entry leaves in the home must not break the next.
        for _ in 0..2 {
            let argv = bwrap_enter_args(&opts).expect("argv");
            assert_eq!(held_dirs::in_argv(&argv).len(), 1, "{argv:?}");
            let mut command = sandbox_command(&argv).expect("command");
            held_dirs::inherit(&mut command, &argv);
            let out = command.output().expect("run bwrap");
            held_dirs::release(&argv);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{stderr}");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                "/home/agent/workdir/group/test\ngroup\n"
            );
        }
        assert!(project.join("edited").exists());
    }

    #[test]
    fn a_home_mapping_is_mounted_without_touching_either_home() {
        let Some(shell) = store_path("-bash-", "bin/bash") else {
            return;
        };
        let Some(coreutils) = store_path("-coreutils-", "bin") else {
            return;
        };
        if !bwrap_works() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("root");
        session_root(&root);
        let (own, _, worktree) = mapped_layout(dir.path());
        std::fs::write(worktree.join("hello.txt"), "hi\n").unwrap();
        std::fs::write(own.join(".profile"), "").unwrap();
        let argv = bwrap_enter_args(&BwrapOpts {
            root_store_path: root.to_string_lossy().into_owned(),
            home_dir: own.to_string_lossy().into_owned(),
            workdir_host_path: worktree.to_string_lossy().into_owned(),
            guest_workdir: Some(MAPPED_GUEST.to_string()),
            env: vec![("PATH".to_string(), format!("{coreutils}:/bin:/usr/bin"))],
            command: vec![
                shell,
                "-c".to_string(),
                "pwd; cat ./hello.txt; test -e \"$HOME/.profile\" && echo home-ok; \
                 touch edited"
                    .to_string(),
            ],
            ..Default::default()
        })
        .expect("argv");
        let fds = held_dirs::in_argv(&argv);
        assert_eq!(fds.len(), 1, "the mapping is bound by descriptor: {argv:?}");
        assert!(!argv.iter().any(|arg| arg == &worktree.to_string_lossy()));
        // A child that does not inherit the held directory cannot bind it.
        let orphan = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .expect("run bwrap");
        assert!(!orphan.status.success());

        // Swap the worktree for a link to another session's files after the
        // check: the held directory is still the one checked.
        let secret = dir.path().join("sessions/other/home");
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(secret.join("hello.txt"), "secret\n").unwrap();
        let moved = worktree.with_file_name("t1-moved");
        std::fs::rename(&worktree, &moved).unwrap();
        std::os::unix::fs::symlink(&secret, &worktree).unwrap();

        let mut command = sandbox_command(&argv).expect("command");
        held_dirs::inherit(&mut command, &argv);
        let out = command.output().expect("run bwrap");
        held_dirs::release(&argv);
        assert!(!held_dirs::is_held(fds[0]));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines, [MAPPED_GUEST, "hi", "home-ok"], "{stdout}");
        assert!(
            moved.join("edited").exists(),
            "edits land in the checked directory"
        );
        assert!(!secret.join("edited").exists());
        // The next entry looks again and refuses the link.
        let again = bwrap_enter_args(&BwrapOpts {
            root_store_path: root.to_string_lossy().into_owned(),
            home_dir: own.to_string_lossy().into_owned(),
            workdir_host_path: worktree.to_string_lossy().into_owned(),
            guest_workdir: Some(MAPPED_GUEST.to_string()),
            command: vec!["/bin/true".into()],
            ..Default::default()
        });
        assert!(again.is_err());
        std::fs::remove_file(&worktree).unwrap();
        std::fs::rename(&moved, &worktree).unwrap();
        assert!(
            worktree.join("edited").exists(),
            "edits land in the home session"
        );
        // Only the mount point of the tmpfs reaches the thread's home on disk.
        assert!(!own.join(".t3/worktrees").exists());
    }

    /// The bug this guards: every consumer passes the resolved guest path to
    /// `bwrap_enter_args`, and the default layout's path sits inside the home.
    #[test]
    fn the_default_layout_is_validated_as_allowed() {
        assert!(
            guest_workdir_error(GUEST_WORKDIR).is_none(),
            "the default guest workdir is not a client path"
        );
        let opts = BwrapOpts {
            guest_workdir: Some(GUEST_WORKDIR.to_string()),
            ..session()
        };
        // `build_argv` rather than `bwrap_enter_args`: the layout is what this
        // asserts, and resolving the host binary would make the test depend on
        // bwrap being installed, which a CI runner does not have.
        let argv = build_argv("/bwrap", false, &opts);
        assert!(argv
            .windows(3)
            .any(|w| w == ["--bind", "/host/project", "/home/agent/workdir"]));
        assert!(argv
            .windows(2)
            .any(|w| w[0] == "--chdir" && w[1] == GUEST_WORKDIR));
        // A nested path inside the home is still refused: it would land in the
        // home bind rather than being a workdir of its own.
        assert!(guest_workdir_error("/home/agent/nested").is_some());
    }

    /// The reserved top-level list and the home refusal come from the shared
    /// rule the CLI reads too; adding a root moves both sides.
    #[test]
    fn the_reserved_top_level_list_is_the_shared_one() {
        for entry in rig_core::core::guest_workdir::reserved_top_level() {
            let path = format!("/{entry}/app");
            assert_eq!(
                guest_workdir_error(&path),
                Some(format!(
                    "guest workdir cannot be under /{entry}: the sandbox needs it"
                )),
                "{path}"
            );
        }
        assert_eq!(
            guest_workdir_error("/home/agent/project"),
            Some(format!(
                "guest workdir cannot be inside the agent home ({GUEST_HOME})"
            ))
        );
        // The one path the callers disagree on: the runtime's default layout.
        assert_eq!(guest_workdir_error(GUEST_WORKDIR), None);
    }

    #[test]
    fn workdir_refusals_keep_their_messages() {
        assert_eq!(
            guest_workdir_error("relative/path"),
            Some("guest workdir must be absolute: relative/path".to_string())
        );
        assert_eq!(
            guest_workdir_error("/"),
            Some("guest workdir cannot be the sandbox root".to_string())
        );
        assert_eq!(
            guest_workdir_error("/home//double"),
            Some("guest workdir must not contain empty segments: /home//double".to_string())
        );
        assert_eq!(
            guest_workdir_error("/etc/../x"),
            Some("guest workdir must not contain relative segments: /etc/../x".to_string())
        );
    }

    #[test]
    fn client_workdirs_are_validated() {
        for bad in [
            "relative/path",
            "/",
            "/home/agent",
            "/home/agent/nested",
            "/home//double",
            "/home/wito/../etc",
            "/etc/app",
            "/nix/store/app",
            "/proc/self",
            "/tmp/work",
            "/var/lib/app",
        ] {
            assert!(guest_workdir_error(bad).is_some(), "{bad} must be rejected");
        }
        for good in ["/home/wito/Projects/foo", "/srv/app", "/opt/work/space"] {
            assert!(
                guest_workdir_error(good).is_none(),
                "{good} must be allowed"
            );
        }
    }

    #[test]
    fn bwrap_enter_args_refuses_an_invalid_guest_workdir() {
        let opts = BwrapOpts {
            guest_workdir: Some("/etc".into()),
            ..session()
        };
        let err = bwrap_enter_args(&opts).expect_err("must refuse");
        assert!(
            err.message.contains("cannot be under /etc"),
            "{}",
            err.message
        );
    }

    #[test]
    fn builds_argv_with_session_root_binds_and_command() {
        let opts = BwrapOpts {
            clear_env: Some(false),
            ..session()
        };
        let ov = overlay();
        let mut expected = vec!["/custom/bin/bwrap".to_string()];
        expected.extend(binds());
        expected.extend(ov.clone());
        expected.push(ov[1].clone());
        expected.push("-i".into());
        assert_eq!(build_argv("/custom/bin/bwrap", false, &opts), expected);
    }

    #[test]
    fn a_process_without_a_network_gets_its_own() {
        let argv = build_argv(
            "/b",
            false,
            &BwrapOpts {
                clear_env: Some(false),
                unshare_net: true,
                ..session()
            },
        );
        assert_eq!(argv[..2], ["/b".to_string(), "--unshare-net".to_string()]);
        let shared = build_argv(
            "/b",
            false,
            &BwrapOpts {
                clear_env: Some(false),
                ..session()
            },
        );
        assert!(!shared.iter().any(|a| a == "--unshare-net"));
    }

    #[test]
    fn a_sandbox_gets_its_environment_from_memory_not_from_its_arguments() {
        // `sh` stands in for bwrap: it prints its arguments, then what the
        // descriptor after `--args` holds.
        let script = r#"printf '%s\n' "$@"; cat "/proc/self/fd/$3" | tr '\0' '\n'"#;
        let argv: Vec<String> = [
            "sh",
            "-c",
            script,
            "bwrap",
            "--clearenv", // before the environment
            "--setenv",
            "PATH",
            "/bin",
            "--setenv",
            "API_KEY",
            "s3cret\nline",
            "agent",
            "--setenv",
            "is",
            "the agent's",
        ]
        .map(String::from)
        .to_vec();
        let mut command = sandbox_command(&argv).unwrap();
        // For `cat` and `tr`: the command starts from an empty environment.
        command.env("PATH", std::env::var_os("PATH").unwrap());
        let output = command.output().unwrap();
        let printed = String::from_utf8(output.stdout).unwrap();
        let fd = printed.lines().nth(2).unwrap();
        fd.parse::<i32>().unwrap();
        assert_eq!(
            printed,
            format!(
                "--clearenv\n--args\n{fd}\nagent\n--setenv\nis\nthe agent's\n\
                 --setenv\nPATH\n/bin\n--setenv\nAPI_KEY\ns3cret\nline\n"
            )
        );
    }

    /// What another session's half-opened terminal looks like to this fork.
    #[test]
    fn a_sandbox_inherits_no_descriptor_that_is_not_its_own() {
        use std::os::fd::AsRawFd as _;
        let stray = std::fs::File::open("/dev/null").unwrap();
        // SAFETY: the descriptor is open and stays so for the whole test.
        assert_eq!(
            unsafe { libc::fcntl(stray.as_raw_fd(), libc::F_SETFD, 0) },
            0
        );
        let stray = stray.as_raw_fd();
        let script = format!("[ -e /proc/$$/fd/{stray} ] && echo inherited; echo done");
        let entry = |env: &[&str]| -> Vec<String> {
            ["sh", "-c", &script, "sh"]
                .iter()
                .chain(env)
                .map(|arg| arg.to_string())
                .collect()
        };
        for argv in [entry(&[]), entry(&["--setenv", "K", "v"])] {
            let mut command = sandbox_command(&argv).unwrap();
            command.env("PATH", std::env::var_os("PATH").unwrap());
            let output = command.output().unwrap();
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                "done\n",
                "{argv:?}"
            );
        }
        // The way for a kernel without close_range.
        let mut command = std::process::Command::new("sh");
        command.args(["-c", &script]);
        // SAFETY: as in `sandbox_command`.
        unsafe {
            use std::os::unix::process::CommandExt as _;
            command.pre_exec(|| mark_each_close_on_exec(1024));
        }
        assert_eq!(command.output().unwrap().stdout, b"done\n");
    }

    #[test]
    fn an_environment_value_cannot_add_sandbox_options() {
        for (key, value) in [("K", "v\0--bind\0/\0/host"), ("K\0v\0--share-net", "v")] {
            let argv = ["bwrap", "--setenv", key, value, "agent"].map(String::from);
            let error = sandbox_command(&argv).unwrap_err();
            assert!(error.message.contains("NUL"), "{}", error.message);
        }
    }

    #[test]
    fn clears_env_by_default_and_sets_term() {
        std::env::set_var("TERM", "xterm-kitty");
        let opts = session();
        let ov = overlay();
        let mut expected = vec!["/custom/bin/bwrap".to_string(), "--clearenv".into()];
        expected.extend(binds());
        expected.extend(["--setenv".to_string(), "TERM".into(), "xterm-kitty".into()]);
        expected.extend(ov.clone());
        expected.push(ov[1].clone());
        expected.push("-i".into());
        assert_eq!(build_argv("/custom/bin/bwrap", false, &opts), expected);
        std::env::remove_var("TERM");
    }

    #[test]
    fn resolves_dot_slash_paths_against_home() {
        let opts = BwrapOpts {
            command: vec!["bash".into(), "./harness/opencode/acp.sh".into()],
            ..session()
        };
        let argv = build_argv("/custom/bin/bwrap", false, &opts);
        assert_eq!(
            &argv[argv.len() - 2..],
            [
                "bash".to_string(),
                "/home/agent/harness/opencode/acp.sh".to_string()
            ]
        );
        assert!(!argv.iter().any(|arg| arg == "./harness/opencode/acp.sh"));
    }

    #[test]
    fn binds_the_store_that_contains_the_root() {
        let opts = BwrapOpts {
            root_store_path: "/data/store/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-root".into(),
            ..session()
        };
        let argv = build_argv("/custom/bin/bwrap", false, &opts);
        let i = argv
            .iter()
            .position(|a| a == "/data/store/nix/store")
            .unwrap();
        assert!(i > 0);
        assert_eq!(
            &argv[i - 1..i + 2],
            ["--ro-bind", "/data/store/nix/store", "/nix/store"]
        );
    }

    #[test]
    fn writable_store_overlay_needs_a_writable_nix_parent() {
        let opts = BwrapOpts {
            nix_store: Some(NixStoreMount {
                lower: "/data/store/nix/store".into(),
                upper: "/data/sessions/s1/nix/upper".into(),
                work: "/data/sessions/s1/nix/work".into(),
                state: "/data/sessions/s1/nix/state".into(),
                nix_bin: None,
            }),
            ..session()
        };
        let argv = build_argv("/custom/bin/bwrap", false, &opts);
        let args: Vec<&str> = argv.iter().map(String::as_str).collect();
        // `/nix` is a tmpfs, not a plain `--dir`: the session root carries
        // `/nix/store` read-only, so `--dir /nix` would make `/nix/var/nix`
        // uncreatable (EROFS on bwrap 0.11+).
        assert!(args.windows(2).any(|w| w == ["--tmpfs", "/nix"]));
        assert!(!args.windows(2).any(|w| w == ["--dir", "/nix"]));
        assert!(args.windows(7).any(|w| {
            w == [
                "--tmpfs",
                "/nix",
                "--overlay-src",
                "/data/store/nix/store",
                "--overlay",
                "/data/sessions/s1/nix/upper",
                "/data/sessions/s1/nix/work",
            ]
        }));
        assert!(args.windows(5).any(|w| {
            w == [
                "--dir",
                "/nix/var/nix",
                "--bind",
                "/data/sessions/s1/nix/state",
                "/nix/var/nix",
            ]
        }));
    }

    #[test]
    fn keeps_host_env_when_asked() {
        let opts = session();
        let argv = build_argv("/custom/bin/bwrap", true, &opts);
        assert!(!argv.iter().any(|a| a == "--clearenv"));
        let mut expected = vec!["/custom/bin/bwrap".to_string()];
        expected.extend(binds());
        expected.extend(overlay());
        let ov = overlay();
        expected.push(ov[1].clone());
        expected.push("-i".into());
        assert_eq!(argv, expected);
    }

    #[test]
    fn apparmor_hint_only_for_uid_map_denials() {
        assert!(
            format_bwrap_spawn_hint("bwrap: setting up uid map: Permission denied")
                .contains("apparmor_restrict_unprivileged_userns")
        );
        assert_eq!(
            format_bwrap_spawn_hint("flue: missing FLUE_DATABASE_URL"),
            ""
        );
    }

    #[cfg(unix)]
    #[test]
    fn skips_overlay_when_root_has_a_working_command() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let store_bin = root
            .path()
            .join("nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bash-interactive/bin");
        std::fs::create_dir_all(&store_bin).unwrap();
        std::fs::create_dir_all(root.path().join("bin")).unwrap();
        std::fs::write(store_bin.join("bash"), "").unwrap();
        symlink(
            "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bash-interactive/bin/bash",
            root.path().join("bin/bash"),
        )
        .unwrap();
        let root_str = root.path().to_string_lossy().into_owned();
        assert!(host_command_overlay(&["/bin/bash".to_string()], Some(&root_str)).is_empty());
    }
}

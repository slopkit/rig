use std::os::fd::AsRawFd as _;
use std::os::unix::fs::MetadataExt as _;

use super::{runtime_is_root, Identity, NetRef, NsRef, HELPER_ARG};

pub(super) enum Never {}

/// `net-exec PID:INO [--uid U --gid G] [--join-net] -- argv`: run `argv`
/// (the session's `pasta`, or its firewall loader) as the root of the
/// namespaces the session's holder made: the user namespace that owns its
/// network. The helper drops to the session user, which owns that namespace,
/// and joins it, so `argv` holds every capability over the session's network
/// and none over the pod's. A real root `pasta` would drop to `nobody`, which
/// may not open the namespace; and nothing here stays root in the pod.
/// `--join-net` enters the session's network too (the firewall loader);
/// without it `argv` stays in the pod's (`pasta`, which carries the traffic
/// through sockets there). Only the runtime starts it.
pub(super) fn net_exec(args: &[String]) -> Result<Never, String> {
    use std::os::unix::process::CommandExt as _;
    let parsed = parse_net_exec(args)?;
    let netns = parsed
        .net
        .open()
        .map_err(|e| format!("cannot open the session's network: {e}"))?;
    let owner = ns_ioctl(netns.as_raw_fd(), NS_GET_USERNS)?;
    set_cloexec(owner);
    let mut owner_uid: libc::uid_t = 0;
    // SAFETY: NS_GET_OWNER_UID writes one uid_t through the pointer.
    if unsafe { libc::ioctl(owner, NS_GET_OWNER_UID as _, &mut owner_uid) } != 0 {
        return Err(format!(
            "cannot read the owner of the session's network: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: plain getter.
    let want = parsed
        .identity
        .map_or_else(|| unsafe { libc::geteuid() }, |id| id.uid);
    if owner_uid != want {
        return Err(format!(
            "the session's network belongs to uid {owner_uid}, not {want}"
        ));
    }
    if let Some(id) = parsed.identity {
        drop_to(id)?;
    }
    // The owner rule: a process whose user owns a namespace, in its parent,
    // has every capability in it. Joining needs exactly that.
    // SAFETY: setns on namespace descriptors this process owns.
    if unsafe { libc::setns(owner, libc::CLONE_NEWUSER) } != 0 {
        return Err(format!(
            "cannot join the session's user namespace: {}",
            std::io::Error::last_os_error()
        ));
    }
    if parsed.join_net && unsafe { libc::setns(netns.as_raw_fd(), libc::CLONE_NEWNET) } != 0 {
        return Err(format!(
            "cannot enter the session's network: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `owner` is owned here and not used again.
    unsafe {
        libc::close(owner);
    }
    drop(netns);
    let command = &parsed.command;
    let err = std::process::Command::new(&command[0])
        .args(&command[1..])
        .exec();
    Err(format!("cannot run {}: {err}", command[0]))
}

#[derive(Debug, PartialEq, Eq)]
struct NetExec {
    net: NetRef,
    identity: Option<Identity>,
    join_net: bool,
    command: Vec<String>,
}

fn parse_net_exec(args: &[String]) -> Result<NetExec, String> {
    const USAGE: &str = "net-exec PID:INO [--uid U --gid G] [--join-net] -- argv";
    let net = args
        .first()
        .and_then(|target| NetRef::parse(target))
        .ok_or(USAGE)?;
    let (mut uid, mut gid, mut join_net) = (None, None, false);
    let mut i = 1;
    loop {
        let value = |i: usize| -> Result<u32, String> {
            args.get(i + 1)
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| format!("{} needs a number", args[i]))
        };
        match args.get(i).map(String::as_str) {
            Some("--uid") => uid = Some(value(i)?),
            Some("--gid") => gid = Some(value(i)?),
            Some("--join-net") => {
                join_net = true;
                i += 1;
                continue;
            }
            Some("--") => break,
            Some(other) => return Err(format!("unknown option {other}")),
            None => return Err(USAGE.into()),
        }
        i += 2;
    }
    let identity = match (uid, gid) {
        (Some(uid), Some(gid)) => Some(Identity { uid, gid }),
        (None, None) => None,
        _ => return Err("--uid and --gid go together".into()),
    };
    let command = args[i + 1..].to_vec();
    if command.is_empty() {
        return Err("no command".into());
    }
    Ok(NetExec {
        net,
        identity,
        join_net,
        command,
    })
}

/// The helper's argv that runs `command` as the root of the session's network
/// (`net-exec`): `identity` is the session user the holder runs as.
pub fn net_exec_argv(
    helper: &str,
    net: NetRef,
    identity: Option<Identity>,
    join_net: bool,
) -> Vec<String> {
    let mut argv = vec![
        helper.to_string(),
        HELPER_ARG.to_string(),
        "net-exec".to_string(),
        net.arg(),
    ];
    if let Some(id) = identity {
        argv.extend([
            "--uid".into(),
            id.uid.to_string(),
            "--gid".into(),
            id.gid.to_string(),
        ]);
    }
    if join_net {
        argv.push("--join-net".into());
    }
    argv.push("--".into());
    argv
}

pub(super) fn enter(args: &[String]) -> Result<Never, String> {
    use std::os::unix::process::CommandExt as _;
    let mut identity: Option<Identity> = None;
    let mut ns: Option<NsRef> = None;
    let mut net: Option<NetRef> = None;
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
            "--net" => net = Some(NetRef::parse(value()?).ok_or("bad --net")?),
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
    if let Some(ns) = ns {
        // The session's SysV IPC namespace. Joining needs CAP_SYS_ADMIN here
        // and where it is owned, so only a root helper can, before it drops
        // root. When it cannot, the process gets one of its own: never the
        // runtime's, which every other session would share.
        if !(runtime_is_root() && join_ipc(ns).is_ok()) {
            command.insert(1, "--unshare-ipc".to_string());
        }
    }
    // The session's network, joined before root is dropped (it needs
    // CAP_SYS_ADMIN). Never the runtime's in its place: a failure ends here.
    if let Some(net) = net.or_else(|| ns.and_then(|ns| ns.net_only())) {
        net.enter()
            .map_err(|e| format!("cannot join the session's network: {e}"))?;
    }
    if let Some(id) = identity {
        drop_to(id)?;
    }
    let mut exec = std::process::Command::new(&command[0]);
    // bwrap stays in the sandbox as a process the session can read; it gets
    // nothing of the runtime's environment. Keeping it is a debugging aid for
    // a runtime that is not root, never for one that is.
    if identity.is_some() || rig_core::core::env::var("RIG_BWRAP_KEEP_ENV").as_deref() != Ok("1") {
        exec.env_clear();
    }
    let err = exec.args(&command[1..]).exec();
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

/// Enter the holder's IPC namespace. The descriptor is closed again, so the
/// command never holds it.
fn join_ipc(ns: NsRef) -> Result<(), String> {
    use std::os::fd::IntoRawFd as _;
    let path = format!("/proc/{}/ns/ipc", ns.pid);
    let file = std::fs::File::open(&path).map_err(|e| format!("{path}: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("{path}: {e}"))?;
    if meta.ino() != ns.ipc_ino {
        return Err(format!("{path} is not the session's namespace any more"));
    }
    let fd = file.into_raw_fd();
    // SAFETY: setns on a namespace descriptor this process owns, then close.
    let joined = unsafe { libc::setns(fd, libc::CLONE_NEWIPC) };
    let err = std::io::Error::last_os_error();
    // SAFETY: `fd` is owned here and not used again.
    unsafe {
        libc::close(fd);
    }
    if joined != 0 {
        return Err(format!("setns ipc: {err}"));
    }
    Ok(())
}

/// `NS_GET_USERNS`: the user namespace that owns a namespace.
const NS_GET_USERNS: libc::c_ulong = 0xb701;
/// `NS_GET_PARENT`: a user namespace's parent.
const NS_GET_PARENT: libc::c_ulong = 0xb702;
/// `NS_GET_OWNER_UID`: the user that owns a user namespace, as seen here.
const NS_GET_OWNER_UID: libc::c_ulong = 0xb704;

fn set_cloexec(fd: i32) {
    // SAFETY: fcntl on a descriptor this process owns.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
    }
}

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

    #[test]
    fn net_exec_argv_round_trips() {
        let net = NetRef { pid: 42, ino: 7 };
        let id = Identity {
            uid: 1_073_741_900,
            gid: 1_073_741_900,
        };
        for (identity, join_net) in [(Some(id), true), (Some(id), false), (None, false)] {
            let mut argv = net_exec_argv("/rig", net, identity, join_net);
            assert_eq!(argv[1..3], [HELPER_ARG.to_string(), "net-exec".into()]);
            argv.extend(["/bin/nft".into(), "-f".into(), "-".into()]);
            assert_eq!(
                parse_net_exec(&argv[3..]),
                Ok(NetExec {
                    net,
                    identity,
                    join_net,
                    command: vec!["/bin/nft".into(), "-f".into(), "-".into()],
                })
            );
        }
    }

    #[test]
    fn net_exec_refuses_half_an_identity_and_no_command() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert!(parse_net_exec(&args(&["42:7", "--uid", "5", "--", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "--gid", "5", "--", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "--uid", "x", "--gid", "5", "--", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "--"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42", "--", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "--bogus", "--", "nft"])).is_err());
    }

    #[test]
    fn ns_refs_round_trip_and_reject_garbage() {
        let ns = NsRef {
            pid: 42,
            user_ino: 4026531837,
            pid_ino: 4026531836,
            ipc_ino: 4026531839,
            net_ino: 4026531840,
        };
        assert_eq!(NsRef::parse(&ns.arg()), Some(ns));
        for bad in [
            "",
            "1:2:3:4",
            "a:b:c:d:e",
            "1:2:3:4:5x",
            "99999999999:1:1:1:1",
        ] {
            assert_eq!(NsRef::parse(bad), None, "{bad}");
        }
        assert_eq!(
            ns.net_only(),
            Some(NetRef {
                pid: 42,
                ino: 4026531840
            })
        );
        assert_eq!(NsRef { net_ino: 0, ..ns }.net_only(), None);
        let net = NetRef { pid: 7, ino: 9 };
        assert_eq!(NetRef::parse(&net.arg()), Some(net));
        assert_eq!(NetRef::parse("7"), None);
    }
}

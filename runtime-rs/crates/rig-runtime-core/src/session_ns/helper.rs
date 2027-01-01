use std::ffi::{CStr, OsStr};
use std::io::Read as _;
use std::os::unix::ffi::OsStrExt as _;

use super::entry::{enter, net_exec};
use super::{END_GRACE, HELPER_ARG, HOLD_READY};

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
        // A grace period in milliseconds is for tests.
        Some("hold") => hold(
            args.get(3)
                .and_then(|ms| ms.parse().ok())
                .map_or(END_GRACE, std::time::Duration::from_millis),
        ),
        Some(crate::homes::views::HOLD_MODE) => crate::homes::views::hold_userns(),
        Some("net-exec") => match net_exec(&args[3..]) {
            Ok(never) => match never {},
            Err(message) => {
                eprintln!("rig-sandbox: {message}");
                126
            }
        },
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

/// Copy the environment into memory ([`rig_core::core::env::capture`]), then
/// take every variable `keep` refuses out of the process environment and wipe
/// its original bytes. `remove_var` alone drops a variable for children but
/// leaves the string where the kernel shows it, in `/proc/<pid>/environ`.
/// Call while the process is single-threaded (first thing in `main`).
pub fn scrub_process_env(keep: impl Fn(&str) -> bool) {
    unsafe extern "C" {
        static mut environ: *mut *mut libc::c_char;
    }
    rig_core::core::env::capture();
    let mut wipe: Vec<(*mut libc::c_char, usize)> = Vec::new();
    let mut names: Vec<std::ffi::OsString> = Vec::new();
    // SAFETY: single-threaded (the caller's contract); `environ` is the C
    // library's NULL-terminated array of NUL-terminated strings.
    unsafe {
        let mut entry = environ;
        while !entry.is_null() && !(*entry).is_null() {
            let bytes = CStr::from_ptr(*entry).to_bytes();
            let name = bytes.split(|b| *b == b'=').next().unwrap_or(bytes);
            if !keep(&String::from_utf8_lossy(name)) {
                wipe.push((*entry, bytes.len()));
                names.push(OsStr::from_bytes(name).to_owned());
            }
            entry = entry.add(1);
        }
    }
    for name in &names {
        if !name.is_empty() {
            // SAFETY: single-threaded, per the caller's contract.
            unsafe { std::env::remove_var(name) };
        }
    }
    for (string, len) in wipe {
        // SAFETY: `string` still points at `len` bytes of the original block:
        // `unsetenv` drops the pointer but frees nothing it did not allocate.
        unsafe { std::ptr::write_bytes(string, 0, len) };
    }
}

/// Hold the namespace until the runtime closes stdin. Not dumpable, so the
/// session cannot open its `/proc` entries.
fn hold(grace: std::time::Duration) -> i32 {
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
            Ok(0) => break,
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    reap_namespace(grace);
    0
}

/// Wait up to `grace` for the processes the namespace's init has adopted, then
/// SIGKILL all that is left. Runs in the hold, so also when the runtime
/// crashed. An adopted process is one whose starter is gone, such as a service
/// that was told to stop. Everything else (a shell, an attached terminal) is
/// not waited for: the init exits once it has no child, which ends them too.
fn reap_namespace(grace: std::time::Duration) {
    // `kill(-1)` is every process of the caller's PID namespace but its init
    // and the caller, so this must never run on the host's. The hold is the
    // first child of its namespace's init, PID 2; on a host that is a kernel
    // thread.
    // SAFETY: plain syscalls.
    if unsafe { libc::getpid() != 2 || libc::getppid() != 1 } {
        return;
    }
    let deadline = std::time::Instant::now() + grace;
    loop {
        // First, so that a service told to stop just before has been adopted.
        std::thread::sleep(std::time::Duration::from_millis(100));
        if !init_has_adopted() {
            return;
        }
        if std::time::Instant::now() >= deadline {
            // SAFETY: a plain syscall; see above for its reach.
            unsafe { libc::kill(-1, libc::SIGKILL) };
            return;
        }
    }
}

/// Whether PID 1 of this PID namespace has a child other than the caller.
fn init_has_adopted() -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            return false;
        };
        pid != std::process::id()
            && std::fs::read(entry.path().join("stat"))
                .is_ok_and(|stat| stat_parent(&stat) == Some(1))
    })
}

/// The parent PID in `/proc/<pid>/stat`: the second field after the command,
/// which stands in parentheses and may hold any byte.
fn stat_parent(stat: &[u8]) -> Option<u32> {
    let end = stat.iter().rposition(|byte| *byte == b')')?;
    std::str::from_utf8(&stat[end + 1..])
        .ok()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parent_is_read_past_any_command_name() {
        assert_eq!(stat_parent(b"7 (sleep) S 1 7 7 0"), Some(1));
        assert_eq!(stat_parent(b"7 (a) S 9 (\xff) S 12 7 7 0"), Some(12));
        assert_eq!(stat_parent(b"7 sleep"), None);
    }
}

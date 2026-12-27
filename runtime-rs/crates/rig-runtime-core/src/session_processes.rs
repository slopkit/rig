//! Signals for session process ids.

pub(crate) fn terminate(pid: u32) {
    #[cfg(unix)]
    unsafe {
        // SIGTERM; ESRCH (already gone) is fine.
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

/// Whether a pid still exists. `EPERM` means it exists but is not ours.
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    unsafe {
        if libc::kill(pid as libc::pid_t, 0) == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// SIGKILL, for pids that ignored the SIGTERM drain.
pub(crate) fn sigkill(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

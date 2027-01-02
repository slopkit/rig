//! The processes of one session service.
//!
//! A service runs in a PID namespace of its own below the session's. The
//! process the runtime starts is bwrap's outer part, which only waits for the
//! namespace to end. It is no parent of what runs there: bwrap joins the
//! session's namespace first, so the service's init is a child of the
//! session's holder. Ending the outer part therefore ends nothing, and the
//! service would work on where the runtime cannot reach it. So bwrap reports
//! the init's PID when it starts (`--info-fd`), and a service is told to stop,
//! and killed, through its init.

use std::collections::HashMap;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;
use tokio::io::AsyncReadExt as _;

use crate::log::runtime_log;
use crate::session_processes::{sigkill, terminate};

/// How long a service that was told to stop may take: as long as everything
/// else of a session that stops.
const STOP_GRACE: Duration = Duration::from_secs(30);
/// How long a start waits for what is left of the last one to stop by itself.
const LEFT_GRACE: Duration = Duration::from_secs(2);
/// How long the kernel may take to end what was killed.
const KILL_GRACE: Duration = Duration::from_secs(5);
/// bwrap reports within milliseconds. A start goes on without a report.
const REPORT_TIMEOUT: Duration = Duration::from_secs(5);
const LOOK_EVERY: Duration = Duration::from_millis(20);

/// A process, known by when it started too: its PID can be another's later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Process {
    pid: u32,
    started: u64,
}

impl Process {
    fn of(pid: u32) -> Option<Self> {
        let stat = Stat::of(pid)?;
        (!stat.ended).then_some(Self {
            pid,
            started: stat.started,
        })
    }

    fn alive(self) -> bool {
        Self::of(self.pid) == Some(self)
    }
}

/// What `/proc/<pid>/stat` says.
struct Stat {
    parent: u32,
    started: u64,
    /// A zombie, or about to be gone.
    ended: bool,
}

impl Stat {
    fn of(pid: u32) -> Option<Self> {
        Self::parse(&std::fs::read(format!("/proc/{pid}/stat")).ok()?)
    }

    /// The command stands in parentheses and may hold any byte.
    fn parse(stat: &[u8]) -> Option<Self> {
        let end = stat.iter().rposition(|byte| *byte == b')')?;
        let fields: Vec<&str> = std::str::from_utf8(&stat[end + 1..])
            .ok()?
            .split_whitespace()
            .collect();
        Some(Self {
            ended: matches!(*fields.first()?, "Z" | "X"),
            parent: fields.get(1)?.parse().ok()?,
            started: fields.get(19)?.parse().ok()?,
        })
    }
}

fn children(parent: u32) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter(|pid| Stat::of(*pid).is_some_and(|stat| stat.parent == parent))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceTree {
    /// bwrap's outer part, the runtime's child.
    outer: Option<Process>,
    /// PID 1 of the service's namespace. `None` when bwrap reported none.
    init: Option<Process>,
}

impl ServiceTree {
    pub fn alive(&self) -> bool {
        [self.init, self.outer]
            .into_iter()
            .flatten()
            .any(Process::alive)
    }

    /// Tell the service to stop, and end it when it has or when `grace` is over.
    ///
    /// SIGTERM goes to the command and to what its init has adopted: an init
    /// passes no signal on. bwrap's stays until its last process has exited, so
    /// what the command leaves behind is killed once the command has ended.
    async fn stop_within(self, grace: Duration) {
        let told: Vec<Process> = match self.init.filter(|init| init.alive()) {
            Some(init) => children(init.pid)
                .into_iter()
                .filter_map(Process::of)
                .collect(),
            None => self.outer.into_iter().collect(),
        };
        for process in &told {
            if process.alive() {
                terminate(process.pid);
            }
        }
        ends_within(grace, || told.iter().any(|process| process.alive())).await;
        self.kill();
    }

    /// End every process of the service. The outer part does not notice that
    /// its init was killed, and would wait for ever.
    pub fn kill(&self) {
        for process in [self.init, self.outer].into_iter().flatten() {
            if process.alive() {
                sigkill(process.pid);
            }
        }
    }
}

/// Wait until `alive` says no. `false` when it still says yes after `grace`.
async fn ends_within(grace: Duration, alive: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + grace;
    while alive() {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(LOOK_EVERY).await;
    }
    true
}

/// Every service that has not ended, by session.
fn trees() -> &'static Mutex<HashMap<String, Vec<ServiceTree>>> {
    static TREES: OnceLock<Mutex<HashMap<String, Vec<ServiceTree>>>> = OnceLock::new();
    TREES.get_or_init(Default::default)
}

/// `session_id`'s services that have not ended. Forgets the others.
fn running(session_id: &str) -> Vec<ServiceTree> {
    let mut trees = trees().lock().expect("service trees");
    let Some(of_session) = trees.get_mut(session_id) else {
        return Vec::new();
    };
    of_session.retain(ServiceTree::alive);
    let left = of_session.clone();
    if left.is_empty() {
        trees.remove(session_id);
    }
    left
}

/// Every session's services that have not ended.
pub fn all_running() -> Vec<ServiceTree> {
    let mut trees = trees().lock().expect("service trees");
    trees.retain(|_, of_session| {
        of_session.retain(ServiceTree::alive);
        !of_session.is_empty()
    });
    trees.values().flatten().copied().collect()
}

/// Stop the services of `session_id` whose outer PID is in `pids`, without
/// waiting for them.
pub fn stop(session_id: &str, pids: &[u32]) {
    for tree in running(session_id) {
        if tree.outer.is_some_and(|outer| pids.contains(&outer.pid)) {
            let session_id = session_id.to_string();
            tokio::spawn(async move {
                tree.stop_within(STOP_GRACE).await;
                running(&session_id);
            });
        }
    }
}

/// End what is left of `session_id`'s services before new ones start: a
/// service whose outer part was killed, or one that is still stopping. Two
/// agents at work on one conversation pay for and do everything twice.
pub async fn end_left(session_id: &str) -> Result<(), RigError> {
    let left = running(session_id);
    if left.is_empty() {
        return Ok(());
    }
    runtime_log(format!(
        "session {session_id}: ending what is left of its last services"
    ));
    for tree in left {
        tree.stop_within(LEFT_GRACE).await;
    }
    if ends_within(KILL_GRACE, || !running(session_id).is_empty()).await {
        Ok(())
    } else {
        Err(RigError::new(
            "the session's last services do not end, so no new ones start",
        ))
    }
}

/// The pipe on which bwrap reports the PID of a service's init.
pub struct InitReport {
    reader: tokio::net::unix::pipe::Receiver,
    writer: OwnedFd,
}

impl InitReport {
    pub fn new() -> Result<Self, RigError> {
        let failed = |e: std::io::Error| RigError::new(format!("cannot open a pipe: {e}"));
        // Both ends close on exec; `pass_to` lifts that in one child alone.
        let (reader, writer) = std::io::pipe().map_err(failed)?;
        let reader = tokio::net::unix::pipe::Receiver::from_owned_fd(OwnedFd::from(reader))
            .map_err(failed)?;
        Ok(Self {
            reader,
            writer: writer.into(),
        })
    }

    pub fn bwrap_args(&self) -> [String; 2] {
        ["--info-fd".into(), self.writer.as_raw_fd().to_string()]
    }

    /// Let the child `command` spawns write the report.
    pub fn pass_to(&self, command: &mut tokio::process::Command) {
        let fd = self.writer.as_raw_fd();
        // SAFETY: fcntl is async-signal-safe.
        unsafe {
            command.pre_exec(move || match libc::fcntl(fd, libc::F_SETFD, 0) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            });
        }
    }

    /// Keep the service whose bwrap is `outer` as one of `session_id`'s.
    pub async fn register(self, session_id: &str, outer: u32) {
        let Self { reader, writer } = self;
        // The child has its own; with this one open the report never ends.
        drop(writer);
        let init = tokio::time::timeout(REPORT_TIMEOUT, read_init(reader))
            .await
            .ok()
            .flatten()
            .and_then(Process::of);
        let tree = ServiceTree {
            outer: Process::of(outer),
            init,
        };
        if !tree.alive() {
            return;
        }
        if init.is_none() {
            runtime_log(format!(
                "session {session_id}: bwrap did not say what PID its service has"
            ));
        }
        trees()
            .lock()
            .expect("service trees")
            .entry(session_id.to_string())
            .or_default()
            .push(tree);
    }
}

/// `child-pid` in the JSON object bwrap writes, or `None` when it ended first.
async fn read_init(mut reader: tokio::net::unix::pipe::Receiver) -> Option<u32> {
    let mut report = Vec::new();
    loop {
        if reader.read_buf(&mut report).await.ok()? == 0 {
            return None;
        }
        if let Ok(report) = serde_json::from_slice::<serde_json::Value>(&report) {
            return report.get("child-pid")?.as_u64()?.try_into().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_is_read_past_any_command_name() {
        let stat = Stat::parse(
            b"7 (a) S 9 (\xff) S 12 7 7 0 -1 4194304 1 0 0 0 0 0 0 0 20 0 1 0 4242 0 0",
        )
        .unwrap();
        assert_eq!((stat.parent, stat.started, stat.ended), (12, 4242, false));
        assert!(Stat::parse(b"7 sleep").is_none());
    }

    #[test]
    fn another_process_with_the_same_pid_is_not_the_service() {
        let me = Process::of(std::process::id()).unwrap();
        assert!(me.alive());
        let before = Process {
            started: me.started - 1,
            ..me
        };
        assert!(!before.alive());
    }

    #[tokio::test]
    async fn a_report_cut_short_names_no_init() {
        let report = InitReport::new().unwrap();
        let InitReport { reader, writer } = report;
        use std::io::Write as _;
        let mut writer = std::fs::File::from(writer);
        writer.write_all(b"{\n    \"child-pid\": 12").unwrap();
        drop(writer);
        assert_eq!(read_init(reader).await, None);
    }
}

//! Keeping a remote session's workdir in step with the editor's project.
//!
//! Autobahn does the synchronization. It reaches a peer with `ssh`, has no
//! pluggable transport, and blocks `ProxyCommand` on purpose, but it does offer
//! `AUTOBAHN_SSH`: the binary it invokes instead of `ssh`. That is the seam this
//! module uses. `rig acp-rsh` speaks the little of `ssh` Autobahn needs (an
//! option prefix, `--`, a host, one command) and carries the command over the
//! runtime's exec channel, so no SSH server exists anywhere.
//!
//! An editor session ([`AutobahnSync`]) runs `autobahn sync --watch` for its one
//! pair of roots and never writes the user's own `~/.autobahn/config.toml`. It
//! reads one thing there, the `[defaults]` ignore list, so what the user keeps
//! out of every sync stays out of this one. The session is not one of the groups
//! `autobahn status` lists. A terminal run ([`RunSync`])
//! syncs the two roots once before a turn and once after each, so the agent
//! starts from the files on disk and its edits are here when the turn ends.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;

/// What the proxy needs from a sync engine, so the relay does not depend on
/// Autobahn.
pub trait SyncControl: Send + Sync {
    /// A session now exists: keep `local_path` and `remote_path` in step.
    fn session_started(&self, session: &str, local_path: &str, remote_path: &str);
    /// The editor went away: stop syncing, leave the session alone.
    fn stopped(&self);
}

/// The name a session's shim is saved under: recognisable in `~/.autobahn`, the
/// session name when there is one.
pub fn group_name(session: &str, name: Option<&str>) -> String {
    let label: String = match name {
        Some(name) if !name.trim().is_empty() => name.trim().to_string(),
        _ => session.chars().take(8).collect(),
    };
    let cleaned: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("rig-{}", cleaned.trim_matches('-').to_lowercase())
}

/// The host in a session's replica root. It is made up: `acp-rsh` serves this
/// one and refuses any other, so the shim only ever reaches this session.
pub fn session_host(session: &str) -> String {
    format!("rig-{session}")
}

/// The script Autobahn is told to use instead of `ssh`. It names the session and
/// the runtime, so the shim needs no ambient state.
pub fn shim_script(rig: &Path, session: &str, runtime: &str) -> String {
    format!(
        "#!/bin/sh\n# Written by rig acp for session {session}. Safe to delete.\nexec {} acp-rsh --session {} --runtime {} -- \"$@\"\n",
        shell_quote(&rig.to_string_lossy()),
        shell_quote(session),
        shell_quote(runtime),
    )
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Synchronization for a remote runtime: the shim is prepared and `autobahn` is
/// started when the runtime answers with a session, because only then is the
/// workdir path on the runtime known.
pub struct RemoteSync {
    runtime: String,
    /// One synchronization for each session, so that a second report for a
    /// session replaces the first and `stopped` ends every one.
    inner: Mutex<Vec<(String, AutobahnSync)>>,
}

impl RemoteSync {
    pub fn new(runtime: &str) -> Self {
        Self {
            runtime: runtime.to_string(),
            inner: Mutex::new(Vec::new()),
        }
    }
}

impl SyncControl for RemoteSync {
    fn session_started(&self, session: &str, local_path: &str, remote_path: &str) {
        let mut running = self.inner.lock().expect("remote sync");
        if let Some(at) = running.iter().position(|(id, _)| id == session) {
            running.remove(at).1.shutdown();
        }
        let prepared = AutobahnSync::prepare(session, None, &self.runtime, local_path, remote_path);
        match prepared {
            Ok(sync) => {
                if let Err(err) = sync.start() {
                    eprintln!("rig acp: {err}");
                }
                running.push((session.to_string(), sync));
            }
            Err(err) => eprintln!("rig acp: cannot prepare file sync: {err}"),
        }
    }

    fn stopped(&self) {
        for (_, sync) in self.inner.lock().expect("remote sync").drain(..) {
            sync.shutdown();
        }
    }
}

/// The pause before `autobahn` is started again after it ended on its own. It
/// doubles up to the longest, and starts over after a run that lasted that long.
const RESTART_PAUSE: Duration = Duration::from_secs(1);
const RESTART_PAUSE_MAX: Duration = Duration::from_secs(60);

/// The `autobahn` of one session, and whether it was told to stop.
#[derive(Default)]
struct Watch {
    child: Option<std::process::Child>,
    stopped: bool,
}

/// The running synchronization, once Autobahn was started.
pub struct AutobahnSync {
    shim: PathBuf,
    /// The arguments of `autobahn`, the same for every start.
    args: Vec<String>,
    watch: Arc<Mutex<Watch>>,
}

impl AutobahnSync {
    /// Write the shim for one session's pair of roots. Returns a control whose
    /// `session_started` is a no-op: it already names both paths.
    pub fn prepare(
        session: &str,
        session_name: Option<&str>,
        runtime: &str,
        local_path: &str,
        remote_path: &str,
    ) -> Result<Self, RigError> {
        let home = std::env::var("HOME").map_err(|_| RigError::new("HOME is not set"))?;
        let dir = Path::new(&home).join(".autobahn");
        std::fs::create_dir_all(&dir)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
        let ignores = user_ignores(&dir.join("config.toml"))?;
        let group = group_name(session, session_name);

        let rig = std::env::current_exe()
            .map_err(|e| RigError::new(format!("cannot find the rig binary: {e}")))?;
        let shim = dir.join(format!("{group}-ssh"));
        std::fs::write(&shim, shim_script(&rig, session, runtime))
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", shim.display())))?;
        make_executable(&shim)?;

        Ok(Self {
            shim,
            args: watch_args(
                local_path,
                &format!("{}:{remote_path}", session_host(session)),
                &ignores,
            ),
            watch: Arc::default(),
        })
    }

    /// Start `autobahn sync --watch` for the prepared pair, and again whenever it
    /// ends on its own. Missing binary is not an error: the session works
    /// without sync, and the message says how to get it.
    pub fn start(&self) -> Result<(), RigError> {
        match spawn_watch(&self.shim, &self.args) {
            Ok(child) => {
                self.watch.lock().expect("autobahn child").child = Some(child);
                let (watch, shim) = (Arc::clone(&self.watch), self.shim.clone());
                let args = self.args.clone();
                std::thread::spawn(move || keep_watching(&watch, &shim, &args));
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(RigError::new(
                "autobahn is not on PATH; the session works without file sync. `rig update` \
                 installs it",
            )),
            Err(err) => Err(RigError::new(format!("cannot start autobahn: {err}"))),
        }
    }

    /// Stop the watcher and remove the shim.
    pub fn shutdown(&self) {
        {
            let mut watch = self.watch.lock().expect("autobahn child");
            watch.stopped = true;
            if let Some(mut child) = watch.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        let _ = std::fs::remove_file(&self.shim);
    }
}

/// The patterns the user keeps out of every sync: `ignores` under `[defaults]`
/// in Autobahn's config. `autobahn sync` with two roots does not read that file,
/// so rig passes them on. The file is only read. When it is there and cannot be
/// understood this is an error, and the caller syncs nothing: a file the user
/// excluded must not reach the session because of a typo.
fn user_ignores(config: &Path) -> Result<Vec<String>, RigError> {
    let unreadable = |why: String| {
        RigError::new(format!(
            "cannot read the ignore list in {}: {why}",
            config.display()
        ))
    };
    let text = match std::fs::read_to_string(config) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(unreadable(err.to_string())),
    };
    let config: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| unreadable(e.message().to_string()))?;
    match config.get("defaults").and_then(|d| d.get("ignores")) {
        None => Ok(Vec::new()),
        Some(ignores) => ignores
            .clone()
            .try_into()
            .map_err(|_| unreadable("`ignores` is not a list of patterns".into())),
    }
}

fn spawn_watch(shim: &Path, args: &[String]) -> std::io::Result<std::process::Child> {
    let mut child = Command::new("autobahn")
        .args(args)
        .env("AUTOBAHN_SSH", shim)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || forward_stderr(stderr, std::io::stderr()));
    }
    Ok(child)
}

/// Read `autobahn`'s stderr until it closes, and say each distinct line once:
/// the editor logs ours, and a conflict that stays is reported again on every
/// cycle. Nobody may leave the pipe unread, or `autobahn` blocks on it once it
/// is full and syncs nothing more.
fn forward_stderr(stderr: impl Read, mut out: impl Write) {
    let mut seen = HashSet::new();
    for line in BufReader::new(stderr).split(b'\n') {
        let Ok(line) = line else { break };
        let line = String::from_utf8_lossy(&line).trim().to_string();
        if line.is_empty() {
            continue;
        }
        if seen.len() >= 256 {
            seen.clear();
        }
        if seen.insert(line.clone()) {
            let _ = writeln!(out, "rig acp: autobahn: {line}");
        }
    }
}

/// `autobahn sync --watch` ends when its connection to the session drops, where
/// `autobahn watch` reconnected by itself: start it again, after a growing
/// pause, until `shutdown`.
fn keep_watching(watch: &Mutex<Watch>, shim: &Path, args: &[String]) {
    let (mut pause, mut since) = (RESTART_PAUSE, Instant::now());
    loop {
        std::thread::sleep(Duration::from_millis(250));
        {
            let mut watch = watch.lock().expect("autobahn child");
            if watch.stopped {
                return;
            }
            match watch.child.as_mut().map(|child| child.try_wait()) {
                Some(Ok(None)) => continue,
                Some(Ok(Some(status))) => {
                    eprintln!("rig acp: autobahn ended ({status}); starting it again");
                    watch.child = None;
                }
                _ => {}
            }
        }
        if since.elapsed() > RESTART_PAUSE_MAX {
            pause = RESTART_PAUSE;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(RESTART_PAUSE_MAX);
        let mut watch = watch.lock().expect("autobahn child");
        if watch.stopped {
            return;
        }
        match spawn_watch(shim, args) {
            Ok(child) => (watch.child, since) = (Some(child), Instant::now()),
            Err(err) => eprintln!("rig acp: cannot start autobahn again: {err}"),
        }
    }
}

impl SyncControl for AutobahnSync {
    fn session_started(&self, _session: &str, _local_path: &str, _remote_path: &str) {
        // The group was prepared with both paths before the session existed.
    }

    fn stopped(&self) {
        self.shutdown();
    }
}

fn make_executable(path: &Path) -> Result<(), RigError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)
            .map_err(|e| RigError::new(format!("cannot stat {}: {e}", path.display())))?
            .permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(path, permissions)
            .map_err(|e| RigError::new(format!("cannot chmod {}: {e}", path.display())))?;
    }
    Ok(())
}

/// File sync for `rig run` and `rig attach` on a remote runner.
pub struct RunSync {
    shim: PathBuf,
    local: String,
    replica: String,
}

impl RunSync {
    /// Mirror the current directory into `session`, when its workdir is this
    /// project's (`persistent:t3-<project>-<hash>`, what `rig run` creates on a
    /// remote runner). Syncs once before returning. `None` when the session
    /// keeps its files elsewhere, or Autobahn cannot run: the session works
    /// either way, and one line says why.
    pub fn begin(session: &crate::runtime::session::RuntimeSession, runtime: &str) -> Option<Self> {
        use rig_core::session_wire::WorkdirSpec;
        let local = std::env::current_dir().ok()?.to_string_lossy().into_owned();
        let ours = crate::acp::relay::project_workdir_name(&local);
        if !matches!(&session.workdir, Some(WorkdirSpec::Persistent { name }) if *name == ours) {
            return None;
        }
        let remote = session.fs.as_ref()?.workdir_host_path.clone();
        let home = std::env::var("HOME").ok()?;
        let dir = Path::new(&home).join(".autobahn");
        let rig = std::env::current_exe().ok()?;
        let group = group_name(&session.id, session.name.as_deref());
        let shim = dir.join(format!("{group}-run-ssh"));
        let written = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&shim, shim_script(&rig, &session.id, runtime)))
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", shim.display())))
            .and_then(|()| make_executable(&shim));
        if let Err(err) = written {
            eprintln!("rig: no file sync: {err}");
            return None;
        }
        let sync = Self {
            shim,
            local,
            replica: format!("{}:{remote}", session_host(&session.id)),
        };
        match sync.now() {
            Ok(()) => Some(sync),
            Err(err) => {
                eprintln!("rig: no file sync: {err}");
                None
            }
        }
    }

    /// One two-way pass. A file changed on both sides is left alone and
    /// reported by Autobahn, never overwritten.
    pub fn now(&self) -> Result<(), RigError> {
        let output = Command::new("autobahn")
            .args(once_args(&self.local, &self.replica))
            .env("AUTOBAHN_SSH", &self.shim)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output();
        match output {
            Ok(output) if output.status.success() => Ok(()),
            Ok(output) => Err(RigError::new(format!(
                "autobahn sync failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(RigError::new(
                "autobahn is not on PATH, so the runner works on its own copy of this directory \
                 (`rig update` installs it)",
            )),
            Err(err) => Err(RigError::new(format!("cannot start autobahn: {err}"))),
        }
    }
}

impl Drop for RunSync {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.shim);
    }
}

/// `autobahn sync` for one pass between two roots, conflicts reported.
pub fn once_args(local: &str, replica: &str) -> Vec<String> {
    vec![
        "sync".into(),
        "--mode".into(),
        "two-way-conflict".into(),
        "--".into(),
        local.into(),
        replica.into(),
    ]
}

/// `autobahn sync --watch`: the same pair kept in step until it is stopped.
/// Naming the roots makes Autobahn ignore every configuration file, so the
/// user's ignore list is passed on. `--ignore=` in one word, because a pattern
/// may start with a dash.
pub fn watch_args(local: &str, replica: &str, ignores: &[String]) -> Vec<String> {
    let mut args = once_args(local, replica);
    let options = std::iter::once("--watch".to_string())
        .chain(ignores.iter().map(|pattern| format!("--ignore={pattern}")));
    args.splice(1..1, options);
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_watches_one_pair_and_names_the_made_up_host() {
        assert_eq!(
            watch_args("/home/me/app", "rig-abc:/data/workdirs/t3-app-1", &[]),
            [
                "sync",
                "--watch",
                "--mode",
                "two-way-conflict",
                "--",
                "/home/me/app",
                "rig-abc:/data/workdirs/t3-app-1"
            ]
        );
        assert_eq!(session_host("abc"), "rig-abc");
    }

    #[test]
    fn a_run_syncs_its_two_roots_once_without_a_config() {
        assert_eq!(
            once_args("/home/me/app", "rig-abc:/data/workdirs/t3-app-1"),
            [
                "sync",
                "--mode",
                "two-way-conflict",
                "--",
                "/home/me/app",
                "rig-abc:/data/workdirs/t3-app-1"
            ]
        );
    }

    /// A private HOME and a fake `autobahn` first on PATH, for as long as it
    /// lives. Tests that change HOME and PATH take turns.
    struct Fake {
        base: tempfile::TempDir,
        saved: (Option<std::ffi::OsString>, Option<std::ffi::OsString>),
        _turn: std::sync::MutexGuard<'static, ()>,
    }

    static ENV: Mutex<()> = Mutex::new(());

    impl Fake {
        /// `autobahn` is this shell script, where `@BASE@` is the private
        /// directory.
        fn new(script: &str) -> Self {
            let turn = ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let base = tempfile::tempdir().expect("tempdir");
            let script = script.replace("@BASE@", &base.path().display().to_string());
            std::fs::create_dir_all(base.path().join("home/.autobahn")).unwrap();
            std::fs::create_dir_all(base.path().join("bin")).unwrap();
            let fake = base.path().join("bin/autobahn");
            std::fs::write(&fake, format!("#!/bin/sh\n{script}\n")).unwrap();
            make_executable(&fake).unwrap();
            let saved = (std::env::var_os("HOME"), std::env::var_os("PATH"));
            std::env::set_var("HOME", base.path().join("home"));
            let path = saved.1.clone().unwrap_or_default();
            std::env::set_var(
                "PATH",
                format!(
                    "{}:{}",
                    base.path().join("bin").display(),
                    path.to_string_lossy()
                ),
            );
            Self {
                base,
                saved,
                _turn: turn,
            }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.base.path().join(name)
        }

        /// Wait for a file this many lines long, the way a fake `autobahn`
        /// reports a run.
        fn wait_for_lines(&self, name: &str, lines: usize) -> bool {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                let text = std::fs::read_to_string(self.path(name)).unwrap_or_default();
                if text.lines().count() >= lines {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            for (key, value) in [("HOME", &self.saved.0), ("PATH", &self.saved.1)] {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    /// What one editor session did, from `RemoteSync` to `stopped`.
    struct Session {
        /// The arguments `autobahn` was started with.
        args: Vec<String>,
        /// The shim `AUTOBAHN_SSH` named.
        shim: PathBuf,
        shim_while_running: bool,
        shim_after_stop: bool,
        config_while_running: Option<Vec<u8>>,
        config_after_stop: Option<Vec<u8>>,
    }

    fn run_session(config: Option<&[u8]>) -> Session {
        let fake = Fake::new(
            "printf '%s\\n' \"$@\" > '@BASE@/ran'\nprintf '%s\\n' \"$AUTOBAHN_SSH\" >> '@BASE@/ran'\nexec sleep 60",
        );
        let config_path = fake.path("home/.autobahn/config.toml");
        if let Some(config) = config {
            std::fs::write(&config_path, config).unwrap();
        }
        let sync = RemoteSync::new("https://r.example");
        sync.session_started("s1", "/home/dev/project", "/data/workdirs/e");
        assert!(fake.wait_for_lines("ran", 8));
        let mut lines: Vec<String> = std::fs::read_to_string(fake.path("ran"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        let shim = PathBuf::from(lines.pop().unwrap());
        let shim_while_running = shim.exists();
        let config_while_running = std::fs::read(&config_path).ok();
        sync.stopped();
        Session {
            args: lines,
            shim_while_running,
            shim_after_stop: shim.exists(),
            shim,
            config_while_running,
            config_after_stop: std::fs::read(&config_path).ok(),
        }
    }

    #[test]
    fn an_editor_session_syncs_its_one_pair_and_leaves_the_users_config_alone() {
        let config = SAMPLE.as_bytes();
        let session = run_session(Some(config));
        assert_eq!(session.config_while_running.as_deref(), Some(config));
        assert_eq!(session.config_after_stop.as_deref(), Some(config));
        assert_eq!(
            session.args,
            [
                "sync",
                "--watch",
                "--mode",
                "two-way-conflict",
                "--",
                "/home/dev/project",
                "rig-s1:/data/workdirs/e"
            ]
        );
        assert!(session.shim.ends_with(".autobahn/rig-s1-ssh"));
        assert!(session.shim_while_running);
        assert!(!session.shim_after_stop, "stopping removes the shim");
    }

    #[test]
    fn what_the_user_keeps_out_of_every_sync_stays_out_of_the_session() {
        let config =
            b"[defaults]\nignores = [\".env\", \"-odd\"]\n[groups.work]\nignores = [\"dist\"]\n";
        let session = run_session(Some(config));
        assert_eq!(
            session.args[..4],
            ["sync", "--watch", "--ignore=.env", "--ignore=-odd"]
        );
        assert!(!session.args.iter().any(|arg| arg.contains("dist")));
        assert_eq!(session.config_after_stop.as_deref(), Some(&config[..]));
    }

    #[test]
    fn nothing_is_synced_when_the_ignore_list_cannot_be_read() {
        // Not UTF-8, not TOML, not a list of patterns.
        for config in [
            &b"\xff\xfe[groups.work]\nprimary = \"~/w\"\n"[..],
            b"[defaults\nignores = [\".env\"]\n",
            b"[defaults]\nignores = \".env\"\n",
        ] {
            let fake = Fake::new("echo run >> '@BASE@/runs'");
            let path = fake.path("home/.autobahn/config.toml");
            std::fs::write(&path, config).unwrap();
            let sync = RemoteSync::new("https://r.example");
            sync.session_started("s1", "/home/dev/project", "/data/workdirs/e");
            assert!(sync.inner.lock().unwrap().is_empty());
            assert!(!fake.path("runs").exists());
            assert!(!fake.path("home/.autobahn/rig-s1-ssh").exists());
            assert_eq!(std::fs::read(&path).unwrap(), config);
        }
    }

    #[test]
    fn a_session_creates_no_config_when_the_user_has_none() {
        let session = run_session(None);
        assert_eq!(session.config_while_running, None);
        assert_eq!(session.config_after_stop, None);
        assert_eq!(session.args.first().map(String::as_str), Some("sync"));
    }

    #[test]
    fn autobahn_is_started_again_when_it_ends_on_its_own() {
        // `sync --watch` ends when its connection drops: the first run does.
        let fake = Fake::new(
            "echo run >> '@BASE@/runs'\nif [ \"$(wc -l < '@BASE@/runs')\" -gt 1 ]; then exec sleep 60; fi",
        );
        let sync = RemoteSync::new("https://r.example");
        sync.session_started("s1", "/home/dev/project", "/data/workdirs/e");
        assert!(fake.wait_for_lines("runs", 2), "never started again");
        sync.stopped();
    }

    #[test]
    fn a_stopped_session_is_not_started_again() {
        let fake = Fake::new("echo run >> '@BASE@/runs'");
        let sync = RemoteSync::new("https://r.example");
        sync.session_started("s1", "/home/dev/project", "/data/workdirs/e");
        assert!(fake.wait_for_lines("runs", 1));
        sync.stopped();
        // Longer than the pause before a restart.
        std::thread::sleep(RESTART_PAUSE * 2 + Duration::from_millis(500));
        let runs = std::fs::read_to_string(fake.path("runs")).unwrap();
        assert_eq!(runs.lines().count(), 1, "started again after stopped");
    }

    #[test]
    fn a_second_report_for_a_session_replaces_the_first() {
        let fake = Fake::new("echo run >> '@BASE@/runs'\nexec sleep 60");
        let sync = RemoteSync::new("https://r.example");
        sync.session_started("s1", "/home/dev/project", "/data/workdirs/e");
        assert!(fake.wait_for_lines("runs", 1));
        sync.session_started("s1", "/home/dev/project", "/data/workdirs/e");
        assert!(fake.wait_for_lines("runs", 2));
        assert_eq!(sync.inner.lock().unwrap().len(), 1);
        sync.stopped();
        assert!(sync.inner.lock().unwrap().is_empty());
    }

    #[test]
    fn autobahn_keeps_syncing_while_it_reports_a_conflict_on_every_cycle() {
        // A conflict left unresolved is reported on stderr every cycle. Enough
        // of those fill a pipe nobody reads, and `autobahn` blocks on it.
        let fake = Fake::new(
            "i=0\nwhile [ $i -lt 4000 ]; do echo 'conflict at \"c.txt\" (left unresolved)' >&2; i=$((i+1)); done\necho synced > '@BASE@/after'\nexec sleep 60",
        );
        let sync = RemoteSync::new("https://r.example");
        sync.session_started("s1", "/home/dev/project", "/data/workdirs/e");
        assert!(
            fake.wait_for_lines("after", 1),
            "autobahn blocked on stderr"
        );
        sync.stopped();
    }

    #[test]
    fn a_line_autobahn_repeats_is_forwarded_once() {
        let input: &[u8] = b"conflict at \"c.txt\" (left unresolved)\n\n\
            conflict at \"d.txt\" (left unresolved)\n\
            conflict at \"c.txt\" (left unresolved)\n\xff odd\n";
        let mut out = Vec::new();
        forward_stderr(input, &mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "rig acp: autobahn: conflict at \"c.txt\" (left unresolved)\n\
             rig acp: autobahn: conflict at \"d.txt\" (left unresolved)\n\
             rig acp: autobahn: \u{fffd} odd\n"
        );
    }

    #[test]
    fn autobahn_is_started_again_after_it_could_not_be_started() {
        // `autobahn` ends at once. While the file is open for writing it cannot
        // be run ("text file busy"), which is the one start failure that no
        // other `autobahn` on PATH can answer for.
        let fake = Fake::new(
            "echo run >> '@BASE@/runs'\nif [ \"$(wc -l < '@BASE@/runs')\" -gt 1 ]; then exec sleep 60; fi",
        );
        let sync = RemoteSync::new("https://r.example");
        sync.session_started("s1", "/home/dev/project", "/data/workdirs/e");
        assert!(fake.wait_for_lines("runs", 1));
        let busy = std::fs::OpenOptions::new()
            .append(true)
            .open(fake.path("bin/autobahn"))
            .unwrap();
        // The first new start, after one second, fails; the next is after two.
        std::thread::sleep(RESTART_PAUSE + Duration::from_millis(800));
        drop(busy);
        assert!(
            fake.wait_for_lines("runs", 2),
            "gave up after a failed start"
        );
        sync.stopped();
    }

    const SAMPLE: &str = r#"[defaults]
mode = "two-way-conflict"

[groups.work]
primary = "~/Workspace"
replicas = ["build.audi.de:/home/dev/workspace"]

[groups.backup]
mode = "one-way-primary"
primary = "~/Workspace"
replicas = ["/Volumes/Backup/Workspace"]
"#;

    #[test]
    fn group_names_are_recognisable_and_safe() {
        assert_eq!(group_name("abc12345-def", None), "rig-abc12345");
        assert_eq!(
            group_name("abc12345-def", Some("Review MR 42")),
            "rig-review-mr-42"
        );
        assert_eq!(group_name("abc12345-def", Some("  ")), "rig-abc12345");
    }

    #[test]
    fn the_shim_names_the_session_and_quotes_paths() {
        let script = shim_script(Path::new("/nix/store/x/bin/rig"), "s1", "https://r.example");
        assert!(script.starts_with("#!/bin/sh"));
        assert!(script.contains("'/nix/store/x/bin/rig' acp-rsh --session 's1'"));
        assert!(script.contains("--runtime 'https://r.example' -- \"$@\""));
        // A quote in a path cannot break out of the argument.
        let script = shim_script(Path::new("/tmp/it's/bin/rig"), "s1", "u");
        assert!(script.contains("'/tmp/it'\\''s/bin/rig'"));
    }
}

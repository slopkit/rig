//! Keeping a remote session's workdir in step with the editor's project.
//!
//! Autobahn does the synchronization. It reaches a peer with `ssh`, has no
//! pluggable transport, and blocks `ProxyCommand` on purpose, but it does offer
//! `AUTOBAHN_SSH`: the binary it invokes instead of `ssh`. That is the seam this
//! module uses. `rig acp-rsh` speaks the little of `ssh` Autobahn needs (an
//! option prefix, `--`, a host, one command) and carries the command over the
//! runtime's exec channel, so no SSH server exists anywhere.
//!
//! An editor session ([`AutobahnSync`]) gets one group named `rig-<label>` in
//! the user's own `~/.autobahn/config.toml`, so `autobahn status` shows it and
//! a group left behind names the session that made it, and `autobahn watch`
//! keeps it live. A terminal run ([`RunSync`]) touches no configuration: it
//! syncs the two roots once before a turn and once after each, so the agent
//! starts from the files on disk and its edits are here when the turn ends.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rig_core::core::error::RigError;

/// What the proxy needs from a sync engine, so the relay does not depend on
/// Autobahn.
pub trait SyncControl: Send + Sync {
    /// A session now exists: keep `local_path` and `remote_path` in step.
    fn session_started(&self, session: &str, local_path: &str, remote_path: &str);
    /// The editor went away: stop syncing, leave the session alone.
    fn stopped(&self);
}

/// The group name for a session. Autobahn's own `status` shows this, so it has to
/// be recognisable: the session name when there is one.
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

/// The stanza Autobahn expects, with the replica in `host:path` form. The host is
/// only a label: the shim ignores it and sends the command to the session.
pub fn group_stanza(group: &str, local_path: &str, remote_path: &str, host: &str) -> String {
    format!(
        "\n[groups.{group}]\nmode = \"two-way-conflict\"\nprimary = {primary:?}\nreplicas = [{replica:?}]\n",
        primary = local_path,
        replica = format!("{host}:{remote_path}"),
    )
}

/// Add (or replace) a group in a config file, leaving the rest byte for byte.
pub fn apply_group(config: &str, group: &str, stanza: &str) -> String {
    let config = remove_group(config, group);
    let mut out = config.trim_end().to_string();
    out.push_str(stanza);
    out
}

/// Drop a group's section, up to the next section header.
pub fn remove_group(config: &str, group: &str) -> String {
    let header = format!("[groups.{group}]");
    let mut out = String::with_capacity(config.len());
    let mut skipping = false;
    for line in config.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            skipping = trimmed == header;
            if skipping {
                continue;
            }
        }
        if skipping {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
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

/// Synchronization for a remote runtime: the group is prepared and started when
/// the runtime answers with a session, because only then is the workdir path on
/// the runtime known.
pub struct RemoteSync {
    runtime: String,
    inner: std::sync::Mutex<Option<AutobahnSync>>,
}

impl RemoteSync {
    pub fn new(runtime: &str) -> Self {
        Self {
            runtime: runtime.to_string(),
            inner: std::sync::Mutex::new(None),
        }
    }
}

impl SyncControl for RemoteSync {
    fn session_started(&self, session: &str, local_path: &str, remote_path: &str) {
        let prepared = AutobahnSync::prepare(session, None, &self.runtime, local_path, remote_path);
        match prepared {
            Ok(sync) => {
                if let Err(err) = sync.start() {
                    eprintln!("rig acp: {err}");
                }
                *self.inner.lock().expect("remote sync") = Some(sync);
            }
            Err(err) => eprintln!("rig acp: cannot prepare file sync: {err}"),
        }
    }

    fn stopped(&self) {
        if let Some(sync) = self.inner.lock().expect("remote sync").take() {
            sync.shutdown();
        }
    }
}

/// The running synchronization, once Autobahn was started.
pub struct AutobahnSync {
    group: String,
    config: PathBuf,
    shim: PathBuf,
    child: std::sync::Mutex<Option<std::process::Child>>,
}

impl AutobahnSync {
    /// Prepare a group and start `autobahn watch`. Returns a control whose
    /// `session_started` is a no-op: the group already names both paths.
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
        let group = group_name(session, session_name);
        let host = format!("rig-{session}");

        let rig = std::env::current_exe()
            .map_err(|e| RigError::new(format!("cannot find the rig binary: {e}")))?;
        let shim = dir.join(format!("{group}-ssh"));
        std::fs::write(&shim, shim_script(&rig, session, runtime))
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", shim.display())))?;
        make_executable(&shim)?;

        let config = dir.join("config.toml");
        let existing = std::fs::read_to_string(&config).unwrap_or_default();
        let stanza = group_stanza(&group, local_path, remote_path, &host);
        let updated = apply_group(&existing, &group, &stanza);
        crate::core::atomic::write(&config, updated)
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", config.display())))?;

        Ok(Self {
            group,
            config,
            shim,
            child: std::sync::Mutex::new(None),
        })
    }

    /// Start `autobahn watch` for the prepared config. Missing binary is not an
    /// error: the session works without sync, and the message says how to run it
    /// by hand.
    pub fn start(&self) -> Result<(), RigError> {
        let child = Command::new("autobahn")
            .arg("watch")
            .env("AUTOBAHN_SSH", &self.shim)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        match child {
            Ok(child) => {
                *self.child.lock().expect("autobahn child") = Some(child);
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(RigError::new(
                "autobahn is not on PATH; the session works without file sync. `rig update` \
                 installs it, or run the group by hand: autobahn sync",
            )),
            Err(err) => Err(RigError::new(format!("cannot start autobahn: {err}"))),
        }
    }

    /// Stop the watcher and drop the group, leaving the rest of the file alone.
    pub fn shutdown(&self) {
        if let Some(mut child) = self.child.lock().expect("autobahn child").take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Ok(existing) = std::fs::read_to_string(&self.config) {
            let updated = remove_group(&existing, &self.group);
            let _ = crate::core::atomic::write(&self.config, updated);
        }
        let _ = std::fs::remove_file(&self.shim);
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
        use crate::runtime::session::WorkdirSpec;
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
            replica: format!("rig-{}:{remote}", session.id),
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_group_is_appended_and_removed_without_touching_the_rest() {
        let stanza = group_stanza("rig-editor", "/home/dev/project", "/data/workdirs/e", "h");
        let updated = apply_group(SAMPLE, "rig-editor", &stanza);
        assert!(updated.contains("[groups.rig-editor]"));
        assert!(updated.contains("[groups.work]"));
        assert!(updated.contains("[groups.backup]"));

        let restored = remove_group(&updated, "rig-editor");
        assert!(!restored.contains("rig-editor"));
        assert_eq!(restored.trim_end(), SAMPLE.trim_end());
    }

    #[test]
    fn applying_twice_replaces_instead_of_duplicating() {
        let stanza = group_stanza("rig-editor", "/home/dev/project", "/data/one", "h");
        let once = apply_group(SAMPLE, "rig-editor", &stanza);
        let other = group_stanza("rig-editor", "/home/dev/project", "/data/two", "h");
        let twice = apply_group(&once, "rig-editor", &other);
        assert_eq!(twice.matches("[groups.rig-editor]").count(), 1);
        assert!(twice.contains("/data/two"));
        assert!(!twice.contains("/data/one"));
    }

    #[test]
    fn removing_a_missing_group_is_a_no_op() {
        assert_eq!(
            remove_group(SAMPLE, "rig-none").trim_end(),
            SAMPLE.trim_end()
        );
    }

    #[test]
    fn a_group_uses_two_way_conflict_and_a_labelled_replica() {
        let stanza = group_stanza("rig-a", "/home/dev/project", "/data/workdirs/a", "rig-a");
        assert!(stanza.contains("mode = \"two-way-conflict\""));
        assert!(stanza.contains("primary = \"/home/dev/project\""));
        assert!(stanza.contains("replicas = [\"rig-a:/data/workdirs/a\"]"));
    }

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

//! Trigger handler spawn. Handlers are argv commands executed inside a
//! sandbox, never on the host (Q28(2)): the session's when the trigger has
//! one, else a throwaway one on the agent's session root. stdin is the JSON
//! envelope, env is the agent's secretspec values and nothing of the host.

use std::collections::BTreeMap;

use rig_core::core::error::RigError;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::bwrap::{bwrap_enter_args, sandbox_command, BwrapOpts};
use crate::session_fs::SessionFs;
use crate::session_logs::{LogAppend, LogCategory, ProcessChannel, SessionLogStore};

pub const DEFAULT_HANDLER_TIMEOUT_MS: u64 = 10_000;
/// Where throwaway handler sandboxes keep their home, under the data dir.
pub const TRIGGER_HOMES_DIR: &str = "trigger-homes";

#[derive(Clone, Default)]
pub struct HandlerSpawnOptions {
    pub home: String,
    pub fs: Option<SessionFs>,
    /// argv from `triggers.json` (`[ "qjs", "./triggers/handlers/x.js" ]`).
    pub argv: Vec<String>,
    pub secrets: Vec<(String, String)>,
    pub stdin: String,
    pub timeout_ms: u64,
    pub logs: Option<SessionLogStore>,
    pub session_id: Option<String>,
    /// The agent's session root, for a handler without a session (`fs`).
    pub agent_root: Option<String>,
    /// The runtime's data dir: a throwaway sandbox's home lives under it.
    pub data_dir: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct HandlerSpawnResult {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

/// The handler's variables: its secrets. The sandbox sets `HOME`, `PATH` and
/// `TERM` itself; nothing of the runtime's environment crosses.
fn handler_env(secrets: &[(String, String)]) -> BTreeMap<String, String> {
    secrets.iter().cloned().collect()
}

/// A throwaway home and empty workdir for a handler that has no session,
/// owned by the session user. Removed on drop.
struct TempHome {
    dir: std::path::PathBuf,
    /// The handler's own holder: its namespaces and, on a root runtime, its
    /// firewalled network (the pod's is the runtime's).
    holder: String,
}

impl Drop for TempHome {
    fn drop(&mut self) {
        // The handler has finished or timed out: nothing is left to drain.
        crate::session_ns::stop_session_namespace_within(&self.holder, std::time::Duration::ZERO);
        let _ = std::fs::remove_dir_all(&self.dir);
        crate::session_ns::release_identity(&self.dir);
    }
}

fn throwaway_sandbox(
    opts: &HandlerSpawnOptions,
    env: &BTreeMap<String, String>,
) -> Result<(Vec<String>, TempHome), RigError> {
    let root = opts
        .agent_root
        .as_deref()
        .filter(|root| !root.is_empty())
        .ok_or_else(|| RigError::new("no session and no session root for the agent"))?;
    let data_dir = opts
        .data_dir
        .as_deref()
        .ok_or_else(|| RigError::new("no data dir for a throwaway home"))?;
    // `<data>/trigger-homes/<uuid>/home`: the session layout's depth, so the
    // handler gets a session uid of its own, handed back on drop, and
    // traversal is granted the same way.
    let id = uuid::Uuid::new_v4().to_string();
    let dir = data_dir.join(TRIGGER_HOMES_DIR).join(&id);
    let temp = TempHome {
        dir: dir.clone(),
        holder: format!("trigger-{id}"),
    };
    let home = dir.join("home");
    let workdir = dir.join("workdir");
    for path in [&home, &workdir] {
        std::fs::create_dir_all(path)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", path.display())))?;
    }
    let fs = SessionFs {
        home_dir: home.to_string_lossy().into_owned(),
        workdir_host_path: workdir.to_string_lossy().into_owned(),
        guest_workdir: crate::bwrap::GUEST_WORKDIR.to_string(),
        root_store_path: root.to_string(),
        nix_upper: None,
        nix_work: None,
        nix_state: None,
        nix_bin: None,
        materialize_path: None,
    };
    crate::session_ns::own_session_files(&fs)?;
    // The handler scripts (`./triggers/handlers/…`) are in the materialized
    // home, read-only.
    let mut extra_args = Vec::new();
    let triggers = std::path::Path::new(&opts.home).join("triggers");
    if triggers.is_dir() {
        extra_args.extend([
            "--ro-bind".to_string(),
            triggers.to_string_lossy().into_owned(),
            format!("{}/triggers", crate::bwrap::GUEST_HOME),
        ]);
    }
    // A holder of its own, ended with the home: its own PID namespace and
    // network.
    let argv = bwrap_enter_args(&BwrapOpts {
        session_id: Some(temp.holder.clone()),
        root_store_path: fs.root_store_path.clone(),
        home_dir: fs.home_dir.clone(),
        workdir_host_path: fs.workdir_host_path.clone(),
        guest_workdir: Some(fs.guest_workdir.clone()),
        command: opts.argv.clone(),
        clear_env: Some(true),
        env: env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        new_session: true,
        extra_args,
        ..Default::default()
    })?;
    Ok((argv, temp))
}

pub async fn spawn_handler(opts: HandlerSpawnOptions) -> HandlerSpawnResult {
    if opts.argv.is_empty() {
        return HandlerSpawnResult::default();
    }
    let timeout_ms = if opts.timeout_ms == 0 {
        DEFAULT_HANDLER_TIMEOUT_MS
    } else {
        opts.timeout_ms
    };
    let env = handler_env(&opts.secrets);
    let sandbox = match &opts.fs {
        Some(fs) => bwrap_enter_args(&BwrapOpts {
            clear_env: Some(true),
            env: env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            session_id: opts.session_id.clone(),
            new_session: true,
            nix_store: fs.nix_store_mount(),
            ..BwrapOpts::for_session(fs, opts.argv.clone())
        })
        .map(|argv| (argv, None)),
        None => throwaway_sandbox(&opts, &env).map(|(argv, temp)| (argv, Some(temp))),
    };
    // A handler gets the agent's secrets and a payload anyone can send: it
    // never runs outside a sandbox.
    let sandbox = sandbox.and_then(|(argv, temp)| Ok((sandbox_command(&argv)?, argv, temp)));
    let (command, entry, _temp_home) = match sandbox {
        Ok(built) => built,
        Err(err) => {
            append_trigger(
                &opts,
                &format!("[rig-runtime] trigger handler skipped: {}\n", err.message),
            );
            return HandlerSpawnResult {
                exit_code: None,
                timed_out: false,
            };
        }
    };
    let label = opts.argv.last().cloned().unwrap_or_default();

    let mut command = tokio::process::Command::from(command);
    // The sandbox sets its own environment (`--clearenv`); the helper and bwrap
    // need none of the runtime's either.
    command.env_clear();
    command.current_dir(&opts.home);
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    crate::bwrap::held_dirs::inherit_tokio(&mut command, &entry);
    let spawned = command.spawn();
    crate::bwrap::held_dirs::release(&entry);
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => {
            append_trigger(
                &opts,
                &format!("[rig-runtime] trigger handler failed to start: {e}\n"),
            );
            return HandlerSpawnResult {
                exit_code: None,
                timed_out: false,
            };
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(opts.stdin.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let logs = opts.logs.clone();
    let session_id = opts.session_id.clone();
    let pump_out = pump(
        stdout,
        logs.clone(),
        session_id.clone(),
        ProcessChannel::Stdout,
    );
    let pump_err = pump(
        stderr,
        logs.clone(),
        session_id.clone(),
        ProcessChannel::Stderr,
    );

    let (wait, timed_out) = match tokio::time::timeout(
        std::time::Duration::from_millis(timeout_ms),
        child.wait(),
    )
    .await
    {
        Ok(status) => (status.ok().and_then(|s| s.code()), false),
        Err(_) => {
            let _ = child.kill().await;
            (None, true)
        }
    };
    let _ = tokio::join!(pump_out, pump_err);
    if timed_out {
        append_trigger(
            &opts,
            &format!("[rig-runtime] trigger handler '{label}' timed out after {timeout_ms}ms and was killed\n"),
        );
    } else {
        append_trigger(
            &opts,
            &format!(
                "[rig-runtime] trigger handler '{label}' exited with code {}\n",
                wait.unwrap_or(-1)
            ),
        );
    }
    HandlerSpawnResult {
        exit_code: wait,
        timed_out,
    }
}

async fn pump<R>(
    reader: Option<R>,
    logs: Option<SessionLogStore>,
    session_id: Option<String>,
    channel: ProcessChannel,
) where
    R: AsyncRead + Unpin,
{
    let (Some(mut reader), Some(logs), Some(session_id)) = (reader, logs, session_id) else {
        return;
    };
    let mut buffer = vec![0u8; 4096];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let text = String::from_utf8_lossy(&buffer[..n]).into_owned();
                logs.append(
                    &session_id,
                    LogAppend::process(channel, text).category(LogCategory::Trigger),
                );
            }
        }
    }
}

fn append_trigger(opts: &HandlerSpawnOptions, text: &str) {
    let (Some(logs), Some(session_id)) = (opts.logs.clone(), opts.session_id.clone()) else {
        crate::log::runtime_log(text.trim());
        return;
    };
    logs.append(
        &session_id,
        LogAppend::process(ProcessChannel::Stdout, text.to_string()).category(LogCategory::Trigger),
    );
}

pub struct RunHandlersArgs {
    pub home: String,
    pub fs: Option<SessionFs>,
    pub triggers: Vec<crate::triggers::catalog::TriggerDecl>,
    pub provider_id: String,
    pub matched_kind_names: Vec<String>,
    pub route_params: BTreeMap<String, String>,
    pub secrets: Vec<(String, String)>,
    pub stdin: String,
    pub timeout_ms: u64,
    pub logs: Option<SessionLogStore>,
    pub session_id: Option<String>,
    pub agent_root: Option<String>,
    pub data_dir: Option<std::path::PathBuf>,
}

/// Run every matching trigger that declares a handler, concurrently.
pub async fn run_matching_handlers(args: RunHandlersArgs) -> Result<(), RigError> {
    let trigger_param = args.route_params.get("trigger");
    let targets: Vec<&crate::triggers::catalog::TriggerDecl> = args
        .triggers
        .iter()
        .filter(|t| t.provider == args.provider_id)
        .filter(|t| args.matched_kind_names.contains(&t.kind))
        .filter(|t| t.handler.is_some())
        .filter(|t| trigger_param.map(|name| name == &t.name).unwrap_or(true))
        .collect();
    let mut tasks = Vec::new();
    for t in targets {
        let argv = handler_argv(t.handler.as_ref());
        if argv.is_empty() {
            continue;
        }
        let opts = HandlerSpawnOptions {
            home: args.home.clone(),
            fs: args.fs.clone(),
            argv,
            secrets: args.secrets.clone(),
            stdin: args.stdin.clone(),
            timeout_ms: args.timeout_ms,
            logs: args.logs.clone(),
            session_id: args.session_id.clone(),
            agent_root: args.agent_root.clone(),
            data_dir: args.data_dir.clone(),
        };
        tasks.push(tokio::spawn(spawn_handler(opts)));
    }
    for task in tasks {
        let _ = task.await;
    }
    Ok(())
}

/// Parse a `handler` declaration: an argv array (new contract).
fn handler_argv(handler: Option<&serde_json::Value>) -> Vec<String> {
    match handler {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn handler_argv_reads_arrays_only() {
        assert_eq!(
            handler_argv(Some(&json!(["qjs", "./triggers/handlers/x.js"]))),
            vec!["qjs", "./triggers/handlers/x.js"]
        );
        assert!(handler_argv(Some(&json!("triggers/handlers/x.ts"))).is_empty());
        assert!(handler_argv(None).is_empty());
    }

    fn marker_argv(marker: &std::path::Path) -> Vec<String> {
        vec![
            "/bin/sh".into(),
            "-c".into(),
            format!("touch {}", marker.display()),
        ]
    }

    /// A sandbox that cannot be built means no handler, not a handler on the
    /// host with the agent's secrets.
    #[tokio::test]
    async fn a_handler_whose_sandbox_fails_is_skipped_not_run_on_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let fs = SessionFs {
            home_dir: dir.path().join("home").to_string_lossy().into_owned(),
            workdir_host_path: dir.path().to_string_lossy().into_owned(),
            // Refused by `bwrap_enter_args` before any bwrap is looked up.
            guest_workdir: "/etc".into(),
            root_store_path: "/nix/store/abc-root".into(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        };
        let result = spawn_handler(HandlerSpawnOptions {
            home: dir.path().to_string_lossy().into_owned(),
            fs: Some(fs),
            argv: marker_argv(&marker),
            ..Default::default()
        })
        .await;
        assert_eq!(result.exit_code, None);
        assert!(!marker.exists(), "the handler ran outside a sandbox");

        // No session and no session root for the agent: skipped as well.
        let result = spawn_handler(HandlerSpawnOptions {
            home: dir.path().to_string_lossy().into_owned(),
            argv: marker_argv(&marker),
            data_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .await;
        assert_eq!(result.exit_code, None);
        assert!(!marker.exists(), "the handler ran outside a sandbox");
    }

    fn store_path(marker: &str, relative: &str) -> Option<String> {
        for entry in std::fs::read_dir("/nix/store").ok()?.flatten() {
            if !entry.file_name().to_string_lossy().contains(marker) {
                continue;
            }
            let candidate = entry.path().join(relative);
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
        None
    }

    /// No session yet (Slack's eyes reaction fires first): the handler runs in
    /// a throwaway sandbox on the agent's root, with its scripts read-only, a
    /// home that is removed afterwards, its secrets and nothing of the host.
    #[tokio::test]
    async fn a_handler_without_a_session_runs_in_a_throwaway_sandbox() {
        let Some(bash) = store_path("-bash-", "bin/bash") else {
            return;
        };
        let Ok(bwrap) = crate::bwrap::resolve_bwrap() else {
            return;
        };
        let works = std::process::Command::new(&bwrap)
            .args(["--ro-bind", "/", "/", &bash, "-c", "true"])
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false);
        if !works {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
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
            std::fs::create_dir_all(root.join(path)).unwrap();
        }
        for path in ["etc/resolv.conf", "etc/hosts"] {
            std::fs::write(root.join(path), "").unwrap();
        }
        std::os::unix::fs::symlink(&bash, root.join("bin/bash")).unwrap();
        let materialized = dir.path().join("materialized");
        std::fs::create_dir_all(materialized.join("triggers/handlers")).unwrap();
        std::fs::write(
            materialized.join("triggers/handlers/h.sh"),
            r#"read -r -d '' init < /proc/1/cmdline
[[ $init == *bwrap* ]] || exit 11
[[ $HOME == /home/agent && $PATH == /bin:/usr/bin ]] || exit 12
[[ $SLACK_BOT_TOKEN == xoxb-test ]] || exit 13
[[ -z ${RIG_RUNTIME_TOKEN:-} && -z ${CARGO:-} ]] || exit 14
read -r payload; [[ $payload == '{"event":1}' ]] || exit 15
echo hi > "$HOME/scratch" || exit 16
echo x >> ./triggers/handlers/h.sh 2>/dev/null && exit 17
exit 7
"#,
        )
        .unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let result = spawn_handler(HandlerSpawnOptions {
            home: materialized.to_string_lossy().into_owned(),
            argv: vec!["/bin/bash".into(), "./triggers/handlers/h.sh".into()],
            secrets: vec![("SLACK_BOT_TOKEN".into(), "xoxb-test".into())],
            stdin: "{\"event\":1}\n".into(),
            agent_root: Some(root.to_string_lossy().into_owned()),
            data_dir: Some(data.clone()),
            ..Default::default()
        })
        .await;
        assert_eq!(result.exit_code, Some(7), "{result:?}");
        let left: Vec<_> = std::fs::read_dir(data.join(TRIGGER_HOMES_DIR))
            .unwrap()
            .collect();
        assert!(left.is_empty(), "the throwaway home is removed");
    }
}

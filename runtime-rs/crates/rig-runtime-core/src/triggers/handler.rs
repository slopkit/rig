//! Trigger handler spawn. Handlers are argv commands executed inside the
//! session sandbox (Q28(2)); stdin is the JSON envelope, env is a minimal
//! host allowlist plus the agent's secretspec values.

use std::collections::BTreeMap;

use rig_core::core::error::RigError;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::bwrap::{bwrap_enter_args, BwrapOpts};
use crate::session_fs::SessionFs;
use crate::session_logs::{
    session_log_store, LogAppend, LogCategory, ProcessChannel, SessionLogStore,
};

pub const DEFAULT_HANDLER_TIMEOUT_MS: u64 = 10_000;
const ENV_ALLOWLIST: [&str; 3] = ["PATH", "HOME", "TERM"];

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
}

#[derive(Debug, Clone, Default)]
pub struct HandlerSpawnResult {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

fn handler_env(secrets: &[(String, String)]) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for name in ENV_ALLOWLIST {
        if let Ok(value) = std::env::var(name) {
            env.insert(name.to_string(), value);
        }
    }
    for (key, value) in secrets {
        env.insert(key.clone(), value.clone());
    }
    env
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
    let (program, args) = match &opts.fs {
        Some(fs) => {
            let ok = bwrap_enter_args(&BwrapOpts {
                root_store_path: fs.root_store_path.clone(),
                home_dir: fs.home_dir.clone(),
                workdir_host_path: fs.workdir_host_path.clone(),
                guest_workdir: Some(fs.guest_workdir().to_string()),
                command: opts.argv.clone(),
                clear_env: Some(true),
                env: env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                ..Default::default()
            });
            match ok {
                Ok(argv) => (argv[0].clone(), argv[1..].to_vec()),
                Err(_) => (opts.argv[0].clone(), opts.argv[1..].to_vec()),
            }
        }
        None => (opts.argv[0].clone(), opts.argv[1..].to_vec()),
    };

    let mut command = tokio::process::Command::new(&program);
    command.args(&args);
    command.envs(&env);
    command.current_dir(&opts.home);
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = match command.spawn() {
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
    let label = args.last().cloned().unwrap_or_default();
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

pub fn shared_logs() -> SessionLogStore {
    session_log_store().clone()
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
}

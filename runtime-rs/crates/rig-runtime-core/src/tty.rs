//! The harness's terminal surface: what `rig attach` runs under a PTY.
//!
//! A layer declares `tty = { command, service?, env }`; materialize writes the
//! winner to `runtime.json` `tty`. The terminal is the harness, so it gets the
//! harness env (layer secrets, create-time env, the context→env map), then the
//! env of the service it talks to as the runtime rebound it, then its own `env`.
//! Without a `tty` the agent has no terminal and `rig attach` follows the
//! transcript instead.

use std::collections::BTreeMap;
use std::path::Path;

use rig_core::core::error::RigError;
use serde::Deserialize;

use crate::bwrap::{bwrap_enter_args, BwrapOpts, GUEST_HOME};
use crate::harness_runner::{
    context_env_from_context, harness_process_id, resolve_harness_run, HarnessJson,
};
use crate::secret_guard::{apply_secret_guard, ApplySecretGuardOpts};
use crate::session::SessionRecord;
use crate::session_context::read_session_context;
use crate::session_services::read_services_json;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TtySurface {
    pub command: Vec<String>,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// The agent's terminal, when its `runtime.json` declares one.
pub fn read_tty(home_dir: &Path) -> Option<TtySurface> {
    let text = crate::beneath::read_home_text(home_dir, "runtime.json").ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let surface: TtySurface = serde_json::from_value(value.get("tty")?.clone()).ok()?;
    (!surface.command.is_empty()).then_some(surface)
}

fn set(env: &mut Vec<(String, String)>, key: &str, value: &str) {
    match env.iter_mut().find(|(k, _)| k == key) {
        Some(entry) => entry.1 = value.to_string(),
        None => env.push((key.to_string(), value.to_string())),
    }
}

/// The env the terminal starts with, before the secret guard.
pub fn tty_env(
    session: &SessionRecord,
    surface: &TtySurface,
    home_dir: &Path,
) -> Vec<(String, String)> {
    let mut env = crate::session_secrets::session_secret_env(session, home_dir);
    let context = read_session_context(home_dir);
    for (key, value) in context_env_from_context(home_dir, &context) {
        set(&mut env, &key, &value);
    }
    if let Some(name) = &surface.service {
        let service = read_services_json(&home_dir.to_string_lossy())
            .ok()
            .flatten()
            .and_then(|file| file.services.get(name).cloned());
        for (key, value) in service.and_then(|s| s.env).unwrap_or_default() {
            set(&mut env, &key, &value);
        }
    }
    for (key, value) in &surface.env {
        set(&mut env, key, value);
    }
    set(&mut env, "CI_PROJECT_DIR", "/home/agent/workdir");
    for (key, value) in session_identity_env(session) {
        set(&mut env, &key, &value);
    }
    env
}

/// `RIG_SESSION_ID`, `RIG_SESSION_NAME` (the id when the session has no name)
/// and `RIG_SESSION_AGENT`: which session a process belongs to. Terminals and
/// session services get them.
pub fn session_identity_env(session: &SessionRecord) -> [(String, String); 3] {
    let name = session.name.clone().unwrap_or_else(|| session.id.clone());
    [
        ("RIG_SESSION_ID".to_string(), session.id.clone()),
        ("RIG_SESSION_NAME".to_string(), name),
        ("RIG_SESSION_AGENT".to_string(), session.agent.clone()),
    ]
}

/// The full argv (`bwrap …`) that starts the session's terminal.
pub fn tty_argv(session: &SessionRecord, surface: &TtySurface) -> Result<Vec<String>, RigError> {
    let fs = session
        .fs
        .as_ref()
        .ok_or_else(|| RigError::new(format!("session {} has no filesystem", session.id)))?;
    let home = Path::new(&fs.home_dir);
    let command = resolve_harness_run(&surface.command, GUEST_HOME);
    let process_id = harness_process_id(
        &HarnessJson::Run {
            run: command.clone(),
        },
        &command,
    );
    let guard = apply_secret_guard(&ApplySecretGuardOpts {
        session_id: session.id.clone(),
        home_dir: fs.home_dir.clone(),
        layer_root: fs.materialize_path.clone(),
        root_store_path: fs.root_store_path.clone(),
        process_id,
        env: tty_env(session, surface, home),
        raw: false,
    })?;
    let session_ns = guard.session_ns(&session.id);
    let net_session = guard.net_session(&session.id);
    let no_workspace_env = guard.privileged;
    bwrap_enter_args(&BwrapOpts {
        clear_env: Some(true),
        env: guard.env,
        extra_args: guard.extra_args,
        nix_store: fs.nix_store_mount(),
        // Under a PTY: the terminal stays the process's controlling one.
        session_id: session_ns,
        no_workspace_env,
        net_session,
        ..BwrapOpts::for_session(fs, command)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_with(
        runtime: serde_json::Value,
        services: Option<serde_json::Value>,
    ) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("runtime.json"), runtime.to_string()).unwrap();
        if let Some(services) = services {
            std::fs::write(dir.path().join("services.json"), services.to_string()).unwrap();
        }
        dir
    }

    #[test]
    fn an_agent_without_a_terminal_has_none() {
        let home = home_with(serde_json::json!({ "contextEnv": {} }), None);
        assert_eq!(read_tty(home.path()), None);
        let empty = home_with(serde_json::json!({ "tty": { "command": [] } }), None);
        assert_eq!(read_tty(empty.path()), None);
    }

    #[test]
    fn the_terminal_reaches_the_service_the_session_rebound() {
        let home = home_with(
            serde_json::json!({ "tty": {
                "command": ["bash", "./harness/opencode/tty.sh"],
                "service": "opencode",
                "env": { "TUI": "1" }
            }}),
            // What the runtime wrote after binding a free port.
            Some(serde_json::json!({ "services": { "opencode": {
                "command": ["bash", "./harness/opencode/acp.sh"],
                "env": { "OPENCODE_ACP_LISTEN": "127.0.0.1:41234" }
            }}})),
        );
        let surface = read_tty(home.path()).expect("declared");
        let mut session = SessionRecord {
            id: "s1".into(),
            agent: "coder".into(),
            ..Default::default()
        };
        session.env.insert("TUI".into(), "from-create".into());
        session.env.insert("EXTRA".into(), "x".into());
        let env: BTreeMap<_, _> = tty_env(&session, &surface, home.path())
            .into_iter()
            .collect();
        assert_eq!(env["OPENCODE_ACP_LISTEN"], "127.0.0.1:41234");
        assert_eq!(env["TUI"], "1", "the surface's own env wins");
        assert_eq!(env["EXTRA"], "x");
        assert_eq!(env["RIG_SESSION_AGENT"], "coder");
        assert_eq!(
            resolve_harness_run(&surface.command, GUEST_HOME),
            vec![
                "bash".to_string(),
                format!("{GUEST_HOME}/harness/opencode/tty.sh")
            ]
        );
    }

    #[test]
    fn session_identity_names_the_session_or_falls_back_to_its_id() {
        let mut session = SessionRecord {
            id: "s1".into(),
            agent: "agency-developer".into(),
            ..Default::default()
        };
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert_eq!(
            session_identity_env(&session),
            [
                pair("RIG_SESSION_ID", "s1"),
                pair("RIG_SESSION_NAME", "s1"),
                pair("RIG_SESSION_AGENT", "agency-developer"),
            ]
        );
        session.name = Some("mr-12".into());
        assert_eq!(
            session_identity_env(&session)[1],
            pair("RIG_SESSION_NAME", "mr-12")
        );
    }
}

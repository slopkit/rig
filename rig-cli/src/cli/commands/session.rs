//! `rig session list|get|suspend|resume` (create lands separately).

use crate::cli::args::SessionCmd;
use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::{is_local_url, resolve};
use crate::runtime::session::RuntimeSession;
use crate::runtime::supervisor;

/// Apply a `--runtime URL` flag by overriding the env the endpoint resolver reads.
pub fn apply_runtime_flag(url: Option<&str>) {
    if let Some(url) = url {
        std::env::set_var("RIG_RUNTIME_URL", url);
        std::env::set_var("KIT_RUNTIME_URL", url);
    }
}

/// One row per session, matching `formatSessionRows` in the TypeScript CLI.
pub fn format_session_rows(sessions: &[RuntimeSession]) -> String {
    if sessions.is_empty() {
        return "(no sessions)".to_string();
    }
    sessions
        .iter()
        .map(|session| {
            let progress = session
                .progress
                .as_ref()
                .map(|p| format!("  {p}"))
                .unwrap_or_default();
            format!(
                "{}  {}  {}  {}  {}{}",
                session.id,
                session.name.clone().unwrap_or_else(|| "-".to_string()),
                session.agent,
                session.backend,
                session.status,
                progress
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Resolve a client, auto-starting a local background runtime when the target is
/// local and `--runtime` was not given.
fn client(out: &Output, runtime: Option<&str>) -> Result<RuntimeClient, i32> {
    apply_runtime_flag(runtime);
    let paths = Paths::from_env();
    let endpoint = resolve(&paths);
    if runtime.is_none() && is_local_url(&endpoint.base_url) {
        if let Err(err) = supervisor::background(&paths, None, None) {
            out.error(&err);
            return Err(1);
        }
    }
    RuntimeClient::new(endpoint).map_err(|err| {
        out.error(&err);
        1
    })
}

pub fn dispatch(cmd: &SessionCmd, out: &Output) -> i32 {
    match cmd {
        SessionCmd::List { runtime } => list(out, runtime.as_deref()),
        SessionCmd::Get { target, runtime } => get(out, target, runtime.as_deref()),
        SessionCmd::Suspend { target, runtime } => {
            action(out, target, runtime.as_deref(), "suspend")
        }
        SessionCmd::Resume { target, runtime } => action(out, target, runtime.as_deref(), "resume"),
        SessionCmd::Create { .. } => {
            out.error(&RigError::new("session create is not implemented yet"));
            1
        }
    }
}

fn list(out: &Output, runtime: Option<&str>) -> i32 {
    let client = match client(out, runtime) {
        Ok(client) => client,
        Err(code) => return code,
    };
    match block_on(client.list()) {
        Ok(sessions) => {
            if out.json {
                out.print_json(&serde_json::json!({ "sessions": sessions }));
            } else {
                out.human(&format_session_rows(&sessions));
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn get(out: &Output, target: &str, runtime: Option<&str>) -> i32 {
    let client = match client(out, runtime) {
        Ok(client) => client,
        Err(code) => return code,
    };
    match block_on(client.get(target)) {
        Ok(session) => {
            out.print_json(&session);
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn action(out: &Output, target: &str, runtime: Option<&str>, action: &str) -> i32 {
    let client = match client(out, runtime) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let result = match action {
        "suspend" => block_on(client.suspend(target)),
        _ => block_on(client.resume(target)),
    };
    match result {
        Ok(session) => {
            out.print_json(&session);
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

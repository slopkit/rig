//! MCP servers: detached processes inside the session root.
//!
//! Ported from `runtime/src/session-processes.ts`. A server that exits non-zero
//! is logged and dropped — it never fails an already-created session.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

use rig_core::core::error::RigError;
use serde::Deserialize;

use crate::bwrap::{bwrap_enter_args, BwrapOpts};
use crate::secret_guard::{apply_secret_guard, ApplySecretGuardOpts};
use crate::session::SessionRecord;

#[derive(Debug, Deserialize)]
struct McpFile {
    #[serde(default, rename = "mcpServers")]
    mcp_servers: BTreeMap<String, McpServer>,
}

#[derive(Debug, Deserialize)]
struct McpServer {
    command: String,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
}

fn pids() -> &'static Mutex<HashMap<String, HashSet<u32>>> {
    static PIDS: OnceLock<Mutex<HashMap<String, HashSet<u32>>>> = OnceLock::new();
    PIDS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn session_has_processes(session_id: &str) -> bool {
    pids()
        .lock()
        .expect("session pids")
        .get(session_id)
        .is_some_and(|set| !set.is_empty())
}

/// Session env wins over a same-named static `mcp.json` value.
pub fn merge_mcp_env(
    server_env: Option<&BTreeMap<String, String>>,
    session_env: Option<&BTreeMap<String, String>>,
) -> BTreeMap<String, String> {
    let mut merged = server_env.cloned().unwrap_or_default();
    if let Some(session_env) = session_env {
        for (key, value) in session_env {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged
}

pub fn start_session_processes(
    session: &SessionRecord,
    session_env: &BTreeMap<String, String>,
) -> Result<(), RigError> {
    let Some(fs) = session.fs.as_ref() else {
        return Err(RigError::new(format!(
            "session {} has no filesystem",
            session.id
        )));
    };
    let Ok(text) = crate::beneath::read_home_text(std::path::Path::new(&fs.home_dir), "mcp.json")
    else {
        return Ok(());
    };
    let file: McpFile =
        serde_json::from_str(&text).map_err(|e| RigError::new(format!("invalid mcp.json: {e}")))?;

    let mut children = Vec::new();
    for (name, server) in &file.mcp_servers {
        if server.command.is_empty() {
            return Err(RigError::new(format!("invalid MCP server config: {name}")));
        }
        let merged = merge_mcp_env(server.env.as_ref(), Some(session_env));
        let guard = apply_secret_guard(&ApplySecretGuardOpts {
            session_id: session.id.clone(),
            home_dir: fs.home_dir.clone(),
            layer_root: fs.materialize_path.clone(),
            root_store_path: fs.root_store_path.clone(),
            process_id: format!("mcp:{name}"),
            env: merged.into_iter().collect(),
            raw: false,
        })?;
        let session_ns = guard.session_ns(&session.id);
        let net_session = guard.net_session(&session.id);
        let no_workspace_env = guard.privileged;
        let mut command = vec![server.command.clone()];
        command.extend(server.args.clone().unwrap_or_default());
        let argv = bwrap_enter_args(&BwrapOpts {
            clear_env: Some(true),
            env: guard.env,
            extra_args: guard.extra_args,
            nix_store: fs.nix_store_mount(),
            session_id: session_ns,
            no_workspace_env,
            net_session,
            new_session: true,
            ..BwrapOpts::for_session(fs, command)
        })?;
        let mut command = Command::new(&argv[0]);
        if crate::bwrap::spawn_clears_env() {
            command.env_clear();
        }
        command
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::bwrap::held_dirs::inherit(&mut command, &argv);
        let spawned = command.spawn();
        crate::bwrap::held_dirs::release(&argv);
        let mut child =
            spawned.map_err(|e| RigError::new(format!("cannot start MCP server '{name}': {e}")))?;
        let pid = child.id();
        record_pid(&session.id, pid);
        let session_id = session.id.clone();
        let server_name = name.clone();
        std::thread::spawn(move || {
            let status = child.wait();
            if let Ok(status) = status {
                if !status.success() {
                    crate::log::runtime_log(format!(
                        "MCP server '{server_name}' for session {session_id} exited with code {:?}",
                        status.code()
                    ));
                }
            }
            forget_pid(&session_id, pid);
        });
        children.push(pid);
    }
    Ok(())
}

pub fn stop_session_processes(session: &SessionRecord) {
    let removed = pids().lock().expect("session pids").remove(&session.id);
    if let Some(pids) = removed {
        for pid in pids {
            terminate(pid);
        }
    }
}

fn record_pid(session_id: &str, pid: u32) {
    pids()
        .lock()
        .expect("session pids")
        .entry(session_id.to_string())
        .or_default()
        .insert(pid);
}

fn forget_pid(session_id: &str, pid: u32) {
    if let Some(set) = pids().lock().expect("session pids").get_mut(session_id) {
        set.remove(&pid);
    }
}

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

/// Every tracked MCP pid across sessions, for a graceful shutdown drain.
pub fn tracked_pids() -> Vec<u32> {
    pids()
        .lock()
        .expect("session pids")
        .values()
        .flat_map(|set| set.iter().copied())
        .collect()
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

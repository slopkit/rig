//! `rig session create|list|get|prompt|suspend|resume`.

use std::time::Instant;

use crate::cli::args::SessionCmd;
use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::core::root::workspace_root;
use crate::core::url::encode_path_segment;
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::{is_local_url, resolve_flag};
use crate::runtime::session::RuntimeSession;
use crate::runtime::supervisor;
use rig_core::analytics::lifecycle::{self, RuntimeConnected};
use rig_core::analytics::sanitize::sanitize_agent_ref;
use rig_core::registry::pull::PullPolicy;
use rig_core::session::agent::{resolve_session_agent, SessionSource};
use rig_core::session::secrets::{assert_required_secrets, load_agent_secrets_sync};
use rig_core::session_wire::{CreateSessionRequest, SessionWork, WorkdirSpec};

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
pub(crate) fn client(out: &Output, runtime: Option<&str>) -> Result<RuntimeClient, i32> {
    let paths = Paths::from_env();
    // `--runtime` takes a URL or a name saved by `rig runtime login`, the same way
    // `rig acp --runtime` does.
    let endpoint = match resolve_flag(&paths, runtime) {
        Ok(endpoint) => endpoint,
        Err(err) => {
            out.error(&err);
            return Err(1);
        }
    };
    if matches!(runtime, None | Some("local")) && is_local_url(&endpoint.base_url) {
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

/// Emit `runtime.connected` for a session-create request. Never changes output.
fn record_runtime_connected(client: &RuntimeClient, backend: Option<&str>, started: Instant) {
    let base_url = client.base_url();
    lifecycle::record_runtime(RuntimeConnected {
        runtime_category: base_url.clone(),
        runtime_url: Some(base_url),
        runtime_version: "unknown".to_string(),
        backend: Some(backend.unwrap_or("nix").to_string()),
        duration_ms: Some(lifecycle::elapsed_ms(started)),
    });
}

pub fn dispatch(cmd: &SessionCmd, out: &Output) -> i32 {
    match cmd {
        SessionCmd::List {
            archived,
            all,
            runtime,
        } => {
            let include = if *all {
                Some("all")
            } else if *archived {
                Some("archived")
            } else {
                None
            };
            list(out, runtime.as_deref(), include)
        }
        SessionCmd::Get { target, runtime } => get(out, target, runtime.as_deref()),
        SessionCmd::Suspend { target, runtime } => {
            action(out, target, runtime.as_deref(), "suspend")
        }
        SessionCmd::Resume { target, runtime } => action(out, target, runtime.as_deref(), "resume"),
        SessionCmd::Push {
            target,
            destination,
            to,
            now,
            runtime,
        } => crate::cli::commands::overlay::push(
            out,
            destination,
            crate::cli::commands::overlay::ExportArgs {
                target,
                output: std::path::Path::new(""),
                to,
                now: *now,
                runtime: runtime.as_deref(),
            },
        ),
        SessionCmd::Move {
            target,
            runner,
            now,
            keep,
            runtime,
        } => crate::cli::commands::overlay::move_session(
            out,
            runner,
            *keep,
            crate::cli::commands::overlay::ExportArgs {
                target,
                output: std::path::Path::new(""),
                to: &[],
                now: *now,
                runtime: runtime.as_deref(),
            },
        ),
        SessionCmd::Export {
            target,
            output,
            to,
            now,
            runtime,
        } => crate::cli::commands::overlay::export(
            out,
            crate::cli::commands::overlay::ExportArgs {
                target,
                output,
                to,
                now: *now,
                runtime: runtime.as_deref(),
            },
        ),
        SessionCmd::Prompt {
            target,
            text,
            runtime,
        } => crate::cli::commands::run::session_prompt(out, target, text, runtime.as_deref()),
        SessionCmd::Create {
            agent,
            name,
            backend,
            prompt,
            workdir,
            clone_depth,
            pull,
            runtime,
        } => create(
            out,
            CreateArgs {
                agent,
                name: name.as_deref(),
                backend: backend.as_deref(),
                prompt: prompt.as_deref(),
                workdir: workdir.as_deref(),
                clone_depth: *clone_depth,
                pull: *pull,
                runtime: runtime.as_deref(),
            },
        ),
    }
}

struct CreateArgs<'a> {
    agent: &'a str,
    name: Option<&'a str>,
    backend: Option<&'a str>,
    prompt: Option<&'a str>,
    workdir: Option<&'a str>,
    clone_depth: Option<u32>,
    pull: Option<PullPolicy>,
    runtime: Option<&'a str>,
}

fn workdir_for(args: &CreateArgs) -> Result<Option<WorkdirSpec>, RigError> {
    if args.workdir.is_none() && args.clone_depth.is_some() {
        return Err(RigError::new("--clone-depth requires --workdir clone:URL"));
    }
    args.workdir
        .map(|raw| crate::cli::commands::run::parse_workdir(raw, args.clone_depth))
        .transpose()
}

fn create(out: &Output, args: CreateArgs) -> i32 {
    let workdir = match workdir_for(&args) {
        Ok(workdir) => workdir,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };

    let paths = Paths::from_env();
    let root = workspace_root();

    // Resolve the agent and check required secrets before creating a client,
    // so a bad `--agent` never auto-starts a runtime (TS index.ts:1083-1103).
    let resolved = match resolve_session_agent(&root, paths.data_dir(), args.agent) {
        Ok(resolved) => resolved,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    if resolved.source == SessionSource::Catalog {
        match load_agent_secrets_sync(&root, &resolved.agent) {
            Ok(secrets) => {
                if let Err(err) = assert_required_secrets(&secrets) {
                    out.error(&err);
                    return 1;
                }
            }
            Err(err) => {
                out.error(&err);
                return 1;
            }
        }
    }

    let client = match client(out, args.runtime) {
        Ok(client) => client,
        Err(code) => return code,
    };

    let mut body = CreateSessionRequest {
        name: args.name.map(str::to_string),
        agent: resolved.agent.clone(),
        backend: Some(args.backend.unwrap_or("nix").to_string()),
        work: args.prompt.map(|prompt| SessionWork {
            prompt: Some(prompt.to_string()),
            context: None,
            author: None,
        }),
        workdir: None,
        guest_workdir: None,
        env: None,
        workspace: (resolved.source == SessionSource::Catalog)
            .then(|| root.to_string_lossy().into_owned()),
        pull: args.pull,
    };
    body.set_workdir(workdir);

    // `runtime.connected` is emitted for the create request only, and only when
    // the agent reference survives sanitization (mirrors `sessionAnalyticsRef`).
    let record_connected = sanitize_agent_ref(args.agent).is_some();
    let request_started = Instant::now();
    let created = match block_on(client.create_session(&body)) {
        Ok(created) => {
            if record_connected {
                record_runtime_connected(&client, args.backend, request_started);
            }
            created
        }
        Err(err) => {
            if record_connected {
                record_runtime_connected(&client, args.backend, request_started);
            }
            out.error(&err);
            return 1;
        }
    };

    let session = if created.status == "creating" {
        match block_on(client.wait_for_session(&created.id, |current| {
            let detail = current
                .progress
                .clone()
                .unwrap_or_else(|| current.status.clone());
            eprintln!("rig: session {} {detail}", current.label());
        })) {
            Ok(session) => session,
            Err(err) => {
                out.error(&err);
                return 1;
            }
        }
    } else {
        created
    };

    if session.status == "failed" {
        out.error(&RigError::new(format!(
            "session failed: {}",
            session.error.as_deref().unwrap_or("unknown error")
        )));
        return 1;
    }

    let login = login_ticket(&client);
    out.human(&format_session_started(
        &session,
        &client.base_url(),
        login.as_deref(),
    ));
    0
}

/// Human `session create` summary (5 lines), matching `formatSessionStarted`.
/// A one-time page login, unless the page is out of reach (an SSH tunnel).
pub fn login_ticket(client: &RuntimeClient) -> Option<String> {
    if crate::runtime::ssh::is_tunnel(&client.base_url()) {
        return None;
    }
    block_on(client.create_login_ticket()).ok().flatten()
}

pub fn format_session_started(
    session: &RuntimeSession,
    runtime_url: &str,
    login: Option<&str>,
) -> String {
    let name = session.label();
    // A runner reached over SSH sits behind a tunnel that closes with this
    // command, so a link to it would lead nowhere.
    if crate::runtime::ssh::is_tunnel(runtime_url) {
        return [
            format!("{name}  {}", session.status),
            format!("agent    {}", session.agent),
            format!("backend {}", session.backend),
            format!("id       {}", session.id),
        ]
        .join("\n");
    }
    let origin = url::Url::parse(runtime_url)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_else(|_| runtime_url.trim_end_matches('/').to_string());
    let encoded = encode_path_segment(&name);
    let url = match login {
        Some(ticket) => {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query.append_pair("login", ticket);
            format!("{origin}/sessions/{encoded}?{}", query.finish())
        }
        None => format!("{origin}/sessions/{encoded}"),
    };
    [
        format!("{name}  {}", session.status),
        url,
        format!("agent    {}", session.agent),
        format!("backend {}", session.backend),
        format!("id       {}", session.id),
    ]
    .join("\n")
}

fn list(out: &Output, runtime: Option<&str>, include: Option<&str>) -> i32 {
    let client = match client(out, runtime) {
        Ok(client) => client,
        Err(code) => return code,
    };
    match block_on(client.list_include(include)) {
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

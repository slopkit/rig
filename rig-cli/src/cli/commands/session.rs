//! `rig session list|get|suspend|resume` (create lands separately).

use std::time::Instant;

use crate::analytics::lifecycle::{self, RuntimeConnected};
use crate::analytics::sanitize::sanitize_agent_ref;
use crate::cli::args::SessionCmd;
use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::core::root::resolve_root;
use crate::core::url::encode_path_segment;
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::{is_local_url, resolve};
use crate::runtime::session::{CreateSession, RuntimeSession, WorkdirSpec};
use crate::runtime::supervisor;
use crate::session::agent::{resolve_session_agent, SessionSource};
use crate::session::secrets::{assert_required_secrets, load_agent_secrets_sync};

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
        SessionCmd::Create {
            agent,
            name,
            backend,
            prompt,
            workdir_host,
            workdir_clone,
            workdir_persistent,
            workdir_ref,
            workdir_depth,
            runtime,
        } => create(
            out,
            CreateArgs {
                agent,
                name: name.as_deref(),
                backend: backend.as_deref(),
                prompt: prompt.as_deref(),
                workdir_host: workdir_host.as_deref(),
                workdir_clone: workdir_clone.as_deref(),
                workdir_persistent: workdir_persistent.as_deref(),
                workdir_ref: workdir_ref.as_deref(),
                workdir_depth: workdir_depth.as_deref(),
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
    workdir_host: Option<&'a str>,
    workdir_clone: Option<&'a str>,
    workdir_persistent: Option<&'a str>,
    workdir_ref: Option<&'a str>,
    workdir_depth: Option<&'a str>,
    runtime: Option<&'a str>,
}

fn workdir_for(args: &CreateArgs) -> Result<Option<WorkdirSpec>, RigError> {
    let selected = [
        args.workdir_host.is_some(),
        args.workdir_clone.is_some(),
        args.workdir_persistent.is_some(),
    ]
    .into_iter()
    .filter(|set| *set)
    .count();
    if selected > 1 {
        return Err(RigError::new(
            "session create accepts exactly one of --workdir-host, --workdir-clone, or --workdir-persistent",
        ));
    }
    if args.workdir_ref.is_some() && args.workdir_clone.is_none() {
        return Err(RigError::new("--workdir-ref requires --workdir-clone"));
    }
    if args.workdir_depth.is_some() && args.workdir_clone.is_none() {
        return Err(RigError::new("--workdir-depth requires --workdir-clone"));
    }
    let depth = args
        .workdir_depth
        .map(|value| {
            value.parse::<u32>().map_err(|_| {
                RigError::new(format!(
                    "--workdir-depth expects a number of commits (0 = full history), got {value:?}"
                ))
            })
        })
        .transpose()?;
    Ok(
        match (
            args.workdir_host,
            args.workdir_clone,
            args.workdir_persistent,
        ) {
            (Some(path), _, _) => Some(WorkdirSpec::Host {
                path: path.to_string(),
            }),
            (_, Some(url), _) => Some(WorkdirSpec::Clone {
                url: url.to_string(),
                r#ref: args.workdir_ref.map(str::to_string),
                depth,
            }),
            (_, _, Some(name)) => Some(WorkdirSpec::Persistent {
                name: name.to_string(),
            }),
            _ => None,
        },
    )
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
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let root = resolve_root(&cwd);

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

    let body = CreateSession {
        name: args.name.map(str::to_string),
        image: Some(args.agent.to_string()),
        agent: resolved.agent.clone(),
        backend: Some(args.backend.unwrap_or("nix").to_string()),
        work: args
            .prompt
            .map(|prompt| serde_json::json!({ "prompt": prompt })),
        workdir,
    };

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

    let login = block_on(client.create_login_ticket()).ok().flatten();
    out.human(&format_session_started(
        &session,
        &client.base_url(),
        login.as_deref(),
    ));
    0
}

/// Human `session create` summary (5 lines), matching `formatSessionStarted`.
pub fn format_session_started(
    session: &RuntimeSession,
    runtime_url: &str,
    login: Option<&str>,
) -> String {
    let name = session.label();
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

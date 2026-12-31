//! `rig run`, `rig logs` and `rig session prompt`.
//!
//! `rig run <address> [prompt…]` is the one command: it resolves the address,
//! reuses the session of that name when there is one (resuming it when it is
//! stopped), creates it otherwise, and then either streams one headless turn
//! or opens a chat in the terminal. See the design, section 3.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use rig_core::core::address::{parse_address, Address, Runner};
use rig_core::core::guest_workdir::guest_workdir_decision;
use rig_core::core::session_names::image_name_base;
use rig_core::registry::pull::PullPolicy;
use rig_core::session::agent::{resolve_session_agent, SessionSource};
use rig_core::session::secrets::{assert_required_secrets, load_agent_secrets_sync};
use serde_json::{json, Value};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::core::root::{cwd, workspace_root};
use crate::render::Renderer;
use crate::runtime::client::{RuntimeClient, TurnEnd};
use crate::runtime::endpoint::{self, is_local_url, resolve_flag, RuntimeEndpoint};
use crate::runtime::logs::{read_logs, wants_frame};
use crate::runtime::session::RuntimeSession;
use crate::runtime::supervisor;
use rig_core::session_wire::{CreateSessionRequest, WorkdirSpec};

/// Exit codes shared by `run`, `session prompt` and `logs`.
pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_CANCELLED: i32 = 130;

pub struct RunArgs<'a> {
    pub address: &'a str,
    pub prompt: &'a [String],
    pub detach: bool,
    pub new: bool,
    pub name: Option<&'a str>,
    pub workdir: Option<&'a str>,
    pub clone_depth: Option<u32>,
    pub pull: Option<PullPolicy>,
    pub backend: Option<&'a str>,
    pub runtime: Option<&'a str>,
}

/// Session names the runtime picks: the shared derivation first, and the CLI's
/// tag-stripping tail only when the shared rule refuses the input.
fn image_session_name(image: &str) -> String {
    if let Ok(name) = image_name_base(image) {
        return name;
    }
    let tail = image.rsplit('/').next().unwrap_or(image);
    let tail = tail.split('#').next().unwrap_or(tail);
    tail.split(':').next().unwrap_or(tail).to_string()
}

/// clap value parser for `--pull`.
pub fn parse_pull(raw: &str) -> Result<PullPolicy, String> {
    PullPolicy::parse(raw).map_err(|e| e.message)
}

/// Parse `--workdir kind:arg`.
///
/// - `host:PATH` binds a host directory (relative paths resolve against cwd);
/// - `clone:URL[#REF]` clones a repository on the runtime;
/// - `persistent:NAME` keeps a named directory on the runtime.
pub fn parse_workdir(raw: &str, clone_depth: Option<u32>) -> Result<WorkdirSpec, RigError> {
    let (kind, arg) = raw.split_once(':').ok_or_else(|| {
        RigError::new(format!(
            "--workdir expects kind:arg (host:PATH, clone:URL[#REF], persistent:NAME), got {raw:?}"
        ))
    })?;
    if arg.is_empty() {
        return Err(RigError::new(format!(
            "--workdir {kind}: needs an argument"
        )));
    }
    if clone_depth.is_some() && kind != "clone" {
        return Err(RigError::new("--clone-depth requires --workdir clone:URL"));
    }
    match kind {
        "host" => {
            let path = PathBuf::from(arg);
            let path = if path.is_absolute() {
                path
            } else {
                cwd().join(path)
            };
            Ok(WorkdirSpec::Host {
                path: path.to_string_lossy().into_owned(),
            })
        }
        "clone" => {
            let (url, reference) = match arg.rsplit_once('#') {
                Some((url, reference)) if !reference.is_empty() => {
                    (url, Some(reference.to_string()))
                }
                _ => (arg, None),
            };
            Ok(WorkdirSpec::Clone {
                url: url.to_string(),
                git_ref: reference,
                depth: clone_depth,
            })
        }
        "persistent" => Ok(WorkdirSpec::Persistent {
            name: arg.to_string(),
        }),
        other => Err(RigError::new(format!(
            "unknown workdir kind '{other}' (host, clone, persistent)"
        ))),
    }
}

/// Whether a cwd may be the guest workdir of a local session: the CLI's boolean
/// over the shared sandbox layout rule. A refused cwd keeps the default
/// `/home/agent/workdir` inside the session.
pub fn guest_path_allowed(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    guest_workdir_decision(&normalized_guest_path(path)).is_ok()
}

/// The guest path `path` names, with `.` components and repeated separators
/// dropped the way `Path` compares them, so the shared string rule sees the
/// same path the CLI always did.
fn normalized_guest_path(path: &Path) -> String {
    let mut out = String::new();
    for component in path.components() {
        let text = component.as_os_str().to_string_lossy();
        if text == "/" {
            out.push('/');
        } else {
            if !out.ends_with('/') {
                out.push('/');
            }
            out.push_str(&text);
        }
    }
    out
}

/// The workdir a new session gets when `--workdir` is not given.
///
/// A local runtime binds cwd at the same path, so a path the agent prints is
/// one the user can open. A remote runtime cannot see cwd, so it keeps a
/// directory named after the project, the same one `rig acp` uses.
fn default_workdir(local: bool) -> (WorkdirSpec, Option<String>) {
    let dir = cwd();
    let path = dir.to_string_lossy().into_owned();
    if local {
        let guest = guest_path_allowed(&dir).then(|| path.clone());
        (WorkdirSpec::Host { path }, guest)
    } else {
        (
            WorkdirSpec::Persistent {
                name: crate::acp::relay::project_workdir_name(&path),
            },
            None,
        )
    }
}

/// Where the address runs: the runner it names, `--runtime`, or the default.
pub(crate) fn endpoint_for(
    out: &Output,
    paths: &Paths,
    address: &Address,
    runtime: Option<&str>,
) -> Result<(RuntimeEndpoint, bool), (RigError, i32)> {
    let usage = |message: String| (RigError::new(message), EXIT_USAGE);
    let endpoint = match (&address.runner, runtime) {
        (Some(_), Some(_)) => {
            return Err(usage(
                "name the runner once: either @runner in the address or --runtime".into(),
            ))
        }
        (Some(Runner::Alias(name)), None) if name == "local" => {
            supervisor::background(paths, None, None).map_err(|e| (e, EXIT_FAILED))?;
            return Ok((endpoint::local(paths), true));
        }
        (Some(Runner::Alias(name)), None) => match endpoint::saved(paths, name) {
            Some(endpoint) => endpoint,
            // `name@latest` was the old tag syntax; say so when the "runner"
            // is not one, and never offer to log in to `latest`.
            None if address.image.is_some() && looks_like_tag(name) => {
                return Err(usage(format!(
                    "no runner named '{name}' (tags use ':' — did you mean {}:{name}?)",
                    address.image.as_deref().unwrap_or_default()
                )))
            }
            None => crate::cli::commands::runner::add_unknown(out, name, None)?,
        },
        (Some(Runner::Url(url)), None) => {
            resolve_flag(paths, Some(url)).map_err(|e| (e, EXIT_USAGE))?
        }
        (Some(Runner::Host(host)), None) => {
            let book = crate::runtime::book::load(paths);
            let saved = book
                .runners
                .iter()
                .find(|r| {
                    r.name == *host
                        || url::Url::parse(&r.url)
                            .ok()
                            .map(|u| match u.port() {
                                Some(port) => {
                                    format!("{}:{port}", u.host_str().unwrap_or_default())
                                }
                                None => u.host_str().unwrap_or_default().to_string(),
                            })
                            .as_deref()
                            == Some(host.as_str())
                })
                .cloned();
            match saved {
                Some(runner) => endpoint::endpoint_for(&runner.url, &runner.token),
                None => crate::cli::commands::runner::add_unknown(out, host, Some(host))?,
            }
        }
        (Some(Runner::Ssh { user, host, port }), None) => {
            let url = crate::runtime::ssh::SshTarget {
                user: user.clone(),
                host: host.clone(),
                port: *port,
            }
            .url();
            resolve_flag(paths, Some(&url)).map_err(|e| (e, EXIT_USAGE))?
        }
        (Some(Runner::Did(did)), None) => {
            match crate::runtime::book::load(paths).by_did(did).cloned() {
                Some(runner) => endpoint::endpoint_for(&runner.url, &runner.token),
                None => {
                    return Err(usage(format!(
                        "no saved runner is {did}; add it with `rig runner add <name> <url>`"
                    )))
                }
            }
        }
        (None, flag) => resolve_flag(paths, flag).map_err(|e| (e, EXIT_USAGE))?,
    };
    let local = is_local_url(&endpoint.base_url);
    if local && address.runner.is_none() && runtime.is_none() {
        supervisor::background(paths, None, None).map_err(|e| (e, EXIT_FAILED))?;
    }
    Ok((endpoint, local))
}

fn client_for(endpoint: RuntimeEndpoint) -> Result<RuntimeClient, (RigError, i32)> {
    RuntimeClient::new(endpoint).map_err(|e| (e, EXIT_FAILED))
}

fn fail(out: &Output, (err, code): (RigError, i32)) -> i32 {
    out.error(&err);
    code
}

/// Statuses that take a turn as they are.
fn is_live(status: &str) -> bool {
    matches!(status, "creating" | "running" | "idle")
}

/// Statuses `rig run` resumes before it attaches or prompts.
fn is_resumable(status: &str) -> bool {
    matches!(status, "stopped" | "suspended" | "archived")
}

/// What to send for the turn: the prompt words, else stdin when it is piped.
fn read_prompt(words: &[String]) -> Result<Option<String>, RigError> {
    if !words.is_empty() {
        return Ok(Some(words.join(" ")));
    }
    if std::io::stdin().is_terminal() {
        return Ok(None);
    }
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| RigError::new(format!("cannot read the prompt from stdin: {e}")))?;
    if text.trim().is_empty() {
        return Err(RigError::new(
            "stdin is not a terminal and carried no prompt; pass one: rig run <agent> \"…\"",
        ));
    }
    Ok(Some(text))
}

pub fn run(out: &Output, args: RunArgs) -> i32 {
    let mut address = match parse_address(args.address) {
        Ok(address) => address,
        Err(err) => return fail(out, (err, EXIT_USAGE)),
    };
    if args.new && args.name.is_some() {
        return fail(
            out,
            (
                RigError::new("--new picks a fresh name; drop --name, or drop --new"),
                EXIT_USAGE,
            ),
        );
    }
    if args.new && address.session.is_some() {
        return fail(
            out,
            (
                RigError::new("--new creates a session; the address already names one"),
                EXIT_USAGE,
            ),
        );
    }
    let workdir = match args
        .workdir
        .map(|raw| parse_workdir(raw, args.clone_depth))
        .transpose()
    {
        Ok(workdir) => workdir,
        Err(err) => return fail(out, (err, EXIT_USAGE)),
    };
    if workdir.is_none() && args.clone_depth.is_some() {
        return fail(
            out,
            (
                RigError::new("--clone-depth requires --workdir clone:URL"),
                EXIT_USAGE,
            ),
        );
    }
    if args.detach && !args.prompt.is_empty() {
        return fail(
            out,
            (
                RigError::new("-d starts the session without a turn; drop the prompt or -d"),
                EXIT_USAGE,
            ),
        );
    }
    let prompt = if args.detach {
        None
    } else {
        match read_prompt(args.prompt) {
            Ok(prompt) => prompt,
            Err(err) => return fail(out, (err, EXIT_USAGE)),
        }
    };

    let paths = Paths::from_env();
    let (endpoint, local) = match endpoint_for(out, &paths, &address, args.runtime) {
        Ok(value) => value,
        Err(err) => return fail(out, err),
    };
    let client = match client_for(endpoint) {
        Ok(client) => client,
        Err(err) => return fail(out, err),
    };
    // A sealed overlay continues a session as a new one; any other file is
    // an image archive: imported locally, or pushed to a remote runner.
    let mut overlay_file = None;
    if let Some(file) = address.file.clone() {
        let file = match existing_file(&file) {
            Ok(file) => file,
            Err(err) => return fail(out, err),
        };
        if rig_core::oci::overlay::is_overlay_file(&file).unwrap_or(false) {
            overlay_file = Some(file);
        } else {
            address = match run_file_address(out, &client, &file, local) {
                Ok(address) => address,
                Err(err) => return fail(out, err),
            };
        }
    }

    let session = match &overlay_file {
        Some(file) => fork_overlay(out, &client, file, &address, &args, workdir.is_some()),
        None => ensure_session(out, &client, &paths, &address, &args, workdir, local),
    };
    let session = match session {
        Ok(session) => session,
        Err(err) => return fail(out, err),
    };

    if args.detach {
        let login = crate::cli::commands::session::login_ticket(&client);
        if out.json {
            out.print_json(&session);
        } else {
            out.human(&crate::cli::commands::session::format_session_started(
                &session,
                &client.base_url(),
                login.as_deref(),
            ));
        }
        return EXIT_OK;
    }
    // On a remote runner the session's workdir is this project's copy: sync it
    // before the first turn and again when the run ends.
    let sync = if local {
        None
    } else {
        runner_spec(&paths, &address, args.runtime)
            .and_then(|spec| crate::sync::RunSync::begin(&session, &spec))
    };
    let code = match prompt {
        Some(prompt) => deliver(out, &client, &session, &prompt),
        None => match terminal(&client, &session) {
            Some(code) => code,
            None => chat(out, &client, &session, sync.as_ref()),
        },
    };
    if let Some(sync) = &sync {
        if let Err(err) = sync.now() {
            eprintln!("rig: {}", err.message);
        }
    }
    code
}

/// How a helper process names the runner this run reached: what `--runtime`
/// takes. `None` for the default local runtime, which needs no sync.
fn runner_spec(paths: &Paths, address: &Address, runtime: Option<&str>) -> Option<String> {
    match (&address.runner, runtime) {
        (Some(Runner::Alias(name)), _) => Some(name.clone()),
        (Some(Runner::Url(url)), _) => Some(url.clone()),
        (Some(Runner::Host(host)), _) => Some(host.clone()),
        (Some(Runner::Ssh { user, host, port }), _) => Some(
            crate::runtime::ssh::SshTarget {
                user: user.clone(),
                host: host.clone(),
                port: *port,
            }
            .url(),
        ),
        (Some(Runner::Did(did)), _) => crate::runtime::book::load(paths)
            .by_did(did)
            .map(|runner| runner.name.clone()),
        (None, Some(flag)) => Some(flag.to_string()),
        (None, None) => crate::runtime::book::load(paths).default,
    }
}

/// Import an image file into the local inventory and name it by digest, so
/// the runtime resolves it offline.
fn run_file_address(
    out: &Output,
    client: &RuntimeClient,
    file: &Path,
    local: bool,
) -> Result<Address, (RigError, i32)> {
    if !local {
        // The runner reads past the layers its store has; the rest unpack
        // there, checked against their NAR hashes.
        out.progress(&format!("sending {} to the runner", file.display()));
        let address = crate::cli::commands::image_file::push_file_to_runner(client, file)
            .map_err(|e| (e, EXIT_FAILED))?;
        return parse_address(&address).map_err(|err| (err, EXIT_FAILED));
    }
    let imported =
        crate::cli::commands::image_file::import_file(out, file).map_err(|e| (e, EXIT_FAILED))?;
    out.progress(&format!(
        "{}: {} store paths unpacked, {} already present",
        imported.address, imported.copied, imported.skipped
    ));
    parse_address(&imported.address).map_err(|err| (err, EXIT_FAILED))
}

fn existing_file(file: &Path) -> Result<PathBuf, (RigError, i32)> {
    let file = match file.strip_prefix("~") {
        Ok(rest) => std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(rest),
        Err(_) => file.to_path_buf(),
    };
    if !file.is_file() {
        return Err((
            RigError::new(format!("{} does not exist", file.display())),
            EXIT_USAGE,
        ));
    }
    Ok(file)
}

/// Continue an exported session as a new one: decrypt the overlay here,
/// stream it to the runtime, and wait for the fork to come up. The runtime
/// pulls the base by digest, as for any image.
fn fork_overlay(
    out: &Output,
    client: &RuntimeClient,
    file: &Path,
    address: &Address,
    args: &RunArgs,
    workdir: bool,
) -> Result<RuntimeSession, (RigError, i32)> {
    if workdir {
        out.progress("warning: --workdir is ignored; the overlay carries its own workdir");
    }
    let name = address.session.as_deref().or(args.name);
    out.progress(&format!("decrypting {}", file.display()));
    let (record, created) =
        crate::cli::commands::overlay::import(client, file, name).map_err(|e| (e, EXIT_FAILED))?;
    match &record {
        Some(record) => out.progress(&format!(
            "continuing {} as {} on {}",
            record.name.as_deref().unwrap_or(&record.session_id),
            created.label(),
            record.agent
        )),
        None => out.progress(&format!(
            "the runner opened the overlay; continuing as {}",
            created.label()
        )),
    }
    settle(out, client, created)
}

/// `rig run oci://…` that names a pushed overlay: the runtime refused it
/// because it cannot decrypt it, so fetch it here and fork it.
fn fork_overlay_ref(
    out: &Output,
    client: &RuntimeClient,
    image: &str,
    address: &Address,
    args: &RunArgs,
) -> Result<RuntimeSession, (RigError, i32)> {
    let failed = |e: RigError| (e, EXIT_FAILED);
    let reference = rig_core::oci::distribution::OciRef::parse(image).map_err(failed)?;
    let dir = rig_core::oci::image::BlobStore::in_cache(&rig_nix::command::cache_dir())
        .root()
        .join("tmp");
    std::fs::create_dir_all(&dir).map_err(|e| {
        failed(RigError::new(format!(
            "cannot create {}: {e}",
            dir.display()
        )))
    })?;
    let file = dir.join(format!("overlay-{}.rig", std::process::id()));
    out.progress(&format!("fetching the overlay {reference}"));
    let result = rig_core::oci::overlay::fetch(&reference, &file)
        .map_err(failed)
        .and_then(|()| fork_overlay(out, client, &file, address, args, false));
    let _ = std::fs::remove_file(&file);
    result
}

/// Words that read as tags, not runner names: `name@latest` is the old tag
/// syntax, and nobody names a runner `v2`.
fn looks_like_tag(word: &str) -> bool {
    word == "latest"
        || word == "stable"
        || word == "main"
        || (word.starts_with('v') && word[1..].starts_with(|c: char| c.is_ascii_digit()))
        || word.starts_with(|c: char| c.is_ascii_digit())
}

/// Find the session the address names, resume it, or create it.
fn ensure_session(
    out: &Output,
    client: &RuntimeClient,
    paths: &Paths,
    address: &Address,
    args: &RunArgs,
    workdir: Option<WorkdirSpec>,
    local: bool,
) -> Result<RuntimeSession, (RigError, i32)> {
    let failed = |e: RigError| (e, EXIT_FAILED);
    let wanted = address
        .session
        .clone()
        .or_else(|| args.name.map(str::to_string))
        .or_else(|| address.image.as_deref().map(image_session_name));
    let existing = match (&wanted, args.new) {
        (Some(name), false) => block_on(client.find(name)).map_err(failed)?,
        _ => None,
    }
    .filter(|session| session.status != "recycled");

    if let Some(session) = existing {
        if workdir.is_some() {
            out.progress(&format!(
                "warning: session {} exists; --workdir applies to new sessions only (use --new)",
                session.label()
            ));
        }
        if is_live(&session.status) {
            return settle(out, client, session);
        }
        if is_resumable(&session.status) {
            out.progress(&format!("resuming {}", session.label()));
            let resumed = block_on(client.resume(&session.id)).map_err(failed)?;
            return settle(out, client, resumed);
        }
        return Err((
            RigError::new(format!(
                "session {} is {}{} — start a fresh one with --new",
                session.label(),
                session.status,
                session
                    .error
                    .as_deref()
                    .map(|e| format!(": {e}"))
                    .unwrap_or_default()
            )),
            EXIT_FAILED,
        ));
    }

    let Some(image) = address.image.as_deref() else {
        return Err((
            RigError::new(format!(
                "no session named '{}' — run an agent to create one: rig run <agent>",
                address.session.as_deref().unwrap_or_default()
            )),
            EXIT_FAILED,
        ));
    };

    // Resolve the agent before creating anything, so a typo never makes a
    // session. A local catalog agent builds from this checkout.
    let root = workspace_root();
    let resolved = resolve_session_agent(&root, paths.data_dir(), image).map_err(failed)?;
    // A local runtime resolves the agent's secrets from this machine, so a
    // missing one is caught here; a remote runner resolves them from its own.
    let workspace = if resolved.source == SessionSource::Catalog && local {
        let secrets = load_agent_secrets_sync(&root, &resolved.agent).map_err(failed)?;
        assert_required_secrets(&secrets).map_err(failed)?;
        Some(root.to_string_lossy().into_owned())
    } else {
        None
    };
    // A remote runner cannot build from this checkout: build here and push
    // the part of the closure it lacks, then run it there by digest.
    let pushed = if resolved.source == SessionSource::Catalog && !local {
        Some(
            crate::cli::commands::image_file::push_to_runner(out, client, &resolved.agent)
                .map_err(failed)?,
        )
    } else {
        None
    };
    let (workdir, guest_workdir) = match workdir {
        Some(workdir) => (workdir, None),
        None => default_workdir(local),
    };
    let mut body = CreateSessionRequest {
        // `--new` lets the runtime take the next free suffix.
        name: if args.new { None } else { wanted },
        agent: pushed.clone().unwrap_or_else(|| resolved.agent.clone()),
        backend: Some(args.backend.unwrap_or("nix").to_string()),
        work: None,
        workdir: None,
        guest_workdir,
        env: None,
        workspace,
        pull: args.pull,
    };
    body.set_workdir(Some(workdir));
    out.progress(&format!("starting {image}"));
    let created = block_on(client.create_session(&body)).map_err(failed)?;
    let id = created.id.clone();
    match settle(out, client, created) {
        // Costs nothing for an image: only a refused overlay takes this path.
        Err((err, _))
            if image.starts_with("oci://")
                && err
                    .message
                    .contains(rig_core::oci::overlay::OVERLAY_REF_MARKER) =>
        {
            let _ = block_on(client.delete(&id));
            fork_overlay_ref(out, client, image, address, args)
        }
        settled => settled,
    }
}

/// Wait out `creating`, printing progress on stderr, and refuse a failure.
pub(crate) fn settle(
    out: &Output,
    client: &RuntimeClient,
    session: RuntimeSession,
) -> Result<RuntimeSession, (RigError, i32)> {
    let session = if session.status == "creating" {
        block_on(client.wait_for_session(&session.id, |current| {
            if let Some(detail) = current.progress.as_deref() {
                out.progress(&format!("{} {detail}", current.label()));
            }
        }))
        .map_err(|e| (e, EXIT_FAILED))?
    } else {
        session
    };
    if session.status == "failed" {
        return Err((
            RigError::new(format!(
                "session {} failed: {}",
                session.label(),
                session.error.as_deref().unwrap_or("unknown error")
            )),
            EXIT_FAILED,
        ));
    }
    Ok(session)
}

/// Deliver one turn and stream it; the exit code follows the turn.
pub fn deliver(
    out: &Output,
    client: &RuntimeClient,
    session: &RuntimeSession,
    prompt: &str,
) -> i32 {
    let color = out.color && std::io::stderr().is_terminal();
    let mut renderer = Renderer::new(std::io::stdout(), std::io::stderr(), color);
    let json = out.json;
    let result = block_on(async {
        tokio::select! {
            end = client.prompt_stream(&session.id, prompt, |update| {
                if json {
                    print_line(update);
                } else {
                    renderer.update(update);
                }
            }) => Some(end),
            _ = tokio::signal::ctrl_c() => None,
        }
    });
    renderer.finish();
    let session_name = session.label();
    match result {
        // Dropping the stream closed the response, which cancels the turn.
        None => {
            if json {
                print_line(
                    &json!({"result": {"stopReason": "cancelled", "session": session_name}}),
                );
            } else {
                eprintln!("cancelled");
            }
            EXIT_CANCELLED
        }
        Some(Ok(TurnEnd::Stopped(reason))) => {
            if json {
                print_line(&json!({"result": {"stopReason": reason, "session": session_name}}));
            }
            if reason == "cancelled" {
                EXIT_CANCELLED
            } else {
                EXIT_OK
            }
        }
        Some(Ok(TurnEnd::Failed(message))) => {
            if json {
                print_line(&json!({"error": {"message": message, "session": session_name}}));
            } else {
                renderer_error(color, &message);
            }
            EXIT_FAILED
        }
        Some(Err(err)) => {
            if json {
                print_line(&json!({"error": {"message": err.message, "session": session_name}}));
            } else {
                out.error(&err);
            }
            EXIT_FAILED
        }
    }
}

fn renderer_error(color: bool, message: &str) {
    let mut renderer = Renderer::new(std::io::sink(), std::io::stderr(), color);
    renderer.error(message);
}

fn print_line(value: &Value) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = serde_json::to_writer(&mut lock, value);
    let _ = lock.write_all(b"\n");
    let _ = lock.flush();
}

/// The harness's own terminal, when the agent declares a `tty`: `rig run` in a
/// terminal with no prompt attaches to it. `None` means no terminal, so the
/// caller opens the line chat.
fn terminal(client: &RuntimeClient, session: &RuntimeSession) -> Option<i32> {
    use crate::runtime::attach::{self, AttachOptions, Surface};
    let mut info = block_on(client.attach_info(&session.id)).ok()?;
    info.websocket_path = info.tty.clone()?;
    let opts = AttachOptions {
        surface: Surface::Attach,
        script_lines: None,
        timeout_ms: 24 * 60 * 60 * 1000,
        raw_secrets: false,
    };
    Some(
        match block_on(attach::run(client.endpoint(), &info, opts)) {
            Ok(_) => EXIT_OK,
            Err(err) => {
                eprintln!("rig: {}", err.message);
                EXIT_FAILED
            }
        },
    )
}

/// A chat in the terminal: one line per turn. `Ctrl-C` cancels a running
/// turn; at the prompt it, or `Ctrl-D`, leaves the session running. Agents
/// with a `tty` get their terminal instead ([`terminal`]).
fn chat(
    out: &Output,
    client: &RuntimeClient,
    session: &RuntimeSession,
    sync: Option<&crate::sync::RunSync>,
) -> i32 {
    let color = out.color && std::io::stderr().is_terminal();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Option<String>>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        loop {
            let mut line = String::new();
            match stdin.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    let _ = tx.send(None);
                    return;
                }
                Ok(_) => {
                    if tx.send(Some(line)).is_err() {
                        return;
                    }
                }
            }
        }
    });
    let name = session.label();
    eprintln!(
        "{name} ready — type a message; Ctrl-C cancels a turn, Ctrl-D leaves the session running"
    );
    loop {
        let marker = if color { "\x1b[1m› \x1b[0m" } else { "› " };
        eprint!("{marker}");
        let _ = std::io::stderr().flush();
        let line = block_on(async {
            tokio::select! {
                line = rx.recv() => line.flatten(),
                _ = tokio::signal::ctrl_c() => None,
            }
        });
        let Some(line) = line else {
            eprintln!();
            eprintln!("detached; {name} keeps running (rig run {name} to come back)");
            return EXIT_OK;
        };
        let prompt = line.trim();
        if prompt.is_empty() {
            continue;
        }
        // Edits made here since the last turn reach the runner before this one.
        if let Some(sync) = sync {
            if let Err(err) = sync.now() {
                eprintln!("rig: {}", err.message);
            }
        }
        let mut renderer = Renderer::new(std::io::stdout(), std::io::stderr(), color);
        let result = block_on(async {
            tokio::select! {
                end = client.prompt_stream(&session.id, prompt, |update| renderer.update(update)) => Some(end),
                _ = tokio::signal::ctrl_c() => None,
            }
        });
        renderer.finish();
        match result {
            None => eprintln!("cancelled"),
            Some(Ok(TurnEnd::Stopped(_))) => {}
            Some(Ok(TurnEnd::Failed(message))) => renderer_error(color, &message),
            Some(Err(err)) => out.error(&err),
        }
    }
}

/// Resolve an existing session for `logs` and `session prompt`.
fn existing_session(
    out: &Output,
    target: &str,
    runtime: Option<&str>,
) -> Result<(RuntimeEndpoint, RuntimeClient, RuntimeSession), i32> {
    let address = parse_address(target).map_err(|err| fail(out, (err, EXIT_USAGE)))?;
    let Some(name) = address.session_name().map(str::to_string) else {
        return Err(fail(
            out,
            (
                RigError::new(format!("'{target}' names no session")),
                EXIT_USAGE,
            ),
        ));
    };
    let paths = Paths::from_env();
    let (endpoint, _) =
        endpoint_for(out, &paths, &address, runtime).map_err(|err| fail(out, err))?;
    let client = client_for(endpoint.clone()).map_err(|err| fail(out, err))?;
    match block_on(client.find(&name)) {
        Ok(Some(session)) => Ok((endpoint, client, session)),
        Ok(None) => Err(fail(
            out,
            (
                RigError::new(format!("no session named '{name}'")),
                EXIT_FAILED,
            ),
        )),
        Err(err) => Err(fail(out, (err, EXIT_FAILED))),
    }
}

/// `rig session prompt <session> <text>`: one turn, same output as `rig run`.
pub fn session_prompt(out: &Output, target: &str, words: &[String], runtime: Option<&str>) -> i32 {
    let prompt = match read_prompt(words) {
        Ok(Some(prompt)) => prompt,
        Ok(None) => {
            return fail(
                out,
                (
                    RigError::new("session prompt needs text: rig session prompt <session> \"…\""),
                    EXIT_USAGE,
                ),
            )
        }
        Err(err) => return fail(out, (err, EXIT_USAGE)),
    };
    let (_, client, session) = match existing_session(out, target, runtime) {
        Ok(found) => found,
        Err(code) => return code,
    };
    let session = if is_resumable(&session.status) {
        out.progress(&format!("resuming {}", session.label()));
        match block_on(client.resume(&session.id))
            .map_err(|e| (e, EXIT_FAILED))
            .and_then(|s| settle(out, &client, s))
        {
            Ok(session) => session,
            Err(err) => return fail(out, err),
        }
    } else {
        session
    };
    deliver(out, &client, &session, &prompt)
}

/// `rig logs <session> [-f] [--process]`.
pub fn logs(out: &Output, target: &str, follow: bool, process: bool, runtime: Option<&str>) -> i32 {
    let (endpoint, _, session) = match existing_session(out, target, runtime) {
        Ok(found) => found,
        Err(code) => return code,
    };
    let color = out.color && std::io::stderr().is_terminal();
    let mut renderer = Renderer::new(std::io::stdout(), std::io::stderr(), color);
    let json = out.json;
    let result = block_on(async {
        tokio::select! {
            result = read_logs(&endpoint, &session.id, follow, |frame| {
                if !wants_frame(frame, process) {
                    return;
                }
                if json {
                    print_line(frame);
                } else {
                    renderer.frame(frame);
                }
            }) => result,
            _ = tokio::signal::ctrl_c() => Ok(()),
        }
    });
    renderer.finish();
    match result {
        Ok(()) => EXIT_OK,
        Err(err) => fail(out, (err, EXIT_FAILED)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_built_workdir_json_keeps_todays_keys() {
        let clone = parse_workdir("clone:https://gitlab.com/a/b.git#main", Some(1)).unwrap();
        assert_eq!(
            serde_json::to_value(&clone).unwrap(),
            serde_json::json!({
                "kind": "clone",
                "url": "https://gitlab.com/a/b.git",
                "ref": "main",
                "depth": 1
            })
        );
    }

    #[test]
    fn workdir_kinds_parse() {
        assert_eq!(
            parse_workdir("persistent:notes", None).unwrap(),
            WorkdirSpec::Persistent {
                name: "notes".into()
            }
        );
        assert_eq!(
            parse_workdir("clone:https://gitlab.com/a/b.git#main", Some(0)).unwrap(),
            WorkdirSpec::Clone {
                url: "https://gitlab.com/a/b.git".into(),
                git_ref: Some("main".into()),
                depth: Some(0),
            }
        );
        assert_eq!(
            parse_workdir("clone:git@gitlab.com:a/b.git", None).unwrap(),
            WorkdirSpec::Clone {
                url: "git@gitlab.com:a/b.git".into(),
                git_ref: None,
                depth: None,
            }
        );
        assert_eq!(
            parse_workdir("host:/srv/x", None).unwrap(),
            WorkdirSpec::Host {
                path: "/srv/x".into()
            }
        );
        assert!(parse_workdir("host:", None).is_err());
        assert!(parse_workdir("/srv/x", None).is_err());
        assert!(parse_workdir("volume:x", None).is_err());
        assert!(parse_workdir("host:/x", Some(1)).is_err());
    }

    #[test]
    fn a_relative_host_workdir_resolves_against_cwd() {
        let WorkdirSpec::Host { path } = parse_workdir("host:sub", None).unwrap() else {
            panic!("host workdir");
        };
        assert!(Path::new(&path).is_absolute());
        assert!(path.ends_with("/sub"));
    }

    #[test]
    fn guest_paths_avoid_the_session_root() {
        assert!(guest_path_allowed(Path::new("/home/dev/project")));
        assert!(guest_path_allowed(Path::new("/srv/work")));
        assert!(!guest_path_allowed(Path::new("/tmp/scratch")));
        assert!(!guest_path_allowed(Path::new("/nix/store/x")));
        assert!(!guest_path_allowed(Path::new("/home/agent/workdir")));
        assert!(!guest_path_allowed(Path::new("/")));
        assert!(!guest_path_allowed(Path::new("relative")));
    }

    #[test]
    fn guest_path_components_are_normalized_like_before() {
        assert!(!guest_path_allowed(Path::new("/home/agent")));
        assert!(!guest_path_allowed(Path::new("/home/agent/workdir")));
        assert!(!guest_path_allowed(Path::new("/home//agent")));
        assert!(!guest_path_allowed(Path::new("/home/./agent")));
        assert!(!guest_path_allowed(Path::new("/etc/../x")));
        assert!(guest_path_allowed(Path::new("/home/agentfoo")));
        assert!(guest_path_allowed(Path::new("/home/../srv")));
    }

    #[test]
    fn the_default_session_name_is_the_artifact_name() {
        assert_eq!(image_session_name("deepwriter"), "deepwriter");
        assert_eq!(image_session_name("deepwriter:v2"), "deepwriter");
        assert_eq!(
            image_session_name("ghcr.io/acme/deepwriter:v2"),
            "deepwriter"
        );
        assert_eq!(
            image_session_name("https://repo.slopkit.dev/agents/deepwriter/tags/latest"),
            "deepwriter"
        );
        // The runtime derivation wins where the old CLI parse disagreed.
        assert_eq!(image_session_name("host.io/tags/x"), "host.io");
        assert_eq!(image_session_name("https://host.io/tags/x"), "host.io");
        assert_eq!(
            image_session_name(
                "s3://bucket/x/digests/sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            ),
            "x"
        );
        assert_eq!(image_session_name("deepwriter!"), "deepwriter");
        assert_eq!(image_session_name("deep writer"), "deepwriter");
        assert_eq!(image_session_name("deepwriter@local"), "deepwriter");
        assert_eq!(
            image_session_name("ghcr.io/acme/deepwriter@local"),
            "deepwriter"
        );
        assert_eq!(image_session_name("deepwriter//"), "deepwriter");
    }

    #[test]
    fn refused_name_inputs_keep_the_fallback_result() {
        assert_eq!(image_session_name(""), "");
        assert_eq!(image_session_name("!!!"), "!!!");
        assert_eq!(image_session_name("/"), "");
    }

    #[test]
    fn live_and_resumable_statuses_do_not_overlap() {
        for status in ["creating", "running", "idle"] {
            assert!(is_live(status) && !is_resumable(status));
        }
        for status in ["stopped", "suspended", "archived"] {
            assert!(is_resumable(status) && !is_live(status));
        }
        assert!(!is_live("failed") && !is_resumable("failed"));
    }
}

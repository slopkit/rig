//! `rig runner add|ls|rm|default|show`: the runners this machine talks to.
//!
//! Adding a runner pins its DID (from `/.well-known/rig`) and logs in with the
//! device grant: rig prints a code, the operator approves it in the runner's
//! web UI, and rig receives a durable token. `--token` skips the login.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::cli::args::RunnerCmd;
use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::runtime::book::{self, SavedRunner};
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::{endpoint_for, RuntimeEndpoint};

pub fn dispatch(cmd: &RunnerCmd, out: &Output) -> i32 {
    let result = match cmd {
        RunnerCmd::Add {
            name,
            url,
            token,
            default,
        } => add(out, name, url, token.as_deref(), *default).map(|_| 0),
        RunnerCmd::Ls => ls(out),
        RunnerCmd::Rm { name, keep_token } => rm(out, name, *keep_token),
        RunnerCmd::Default { name } => book::set_default(&Paths::from_env(), name).map(|runner| {
            eprintln!("rig: default runner: {} ({})", runner.name, runner.url);
            0
        }),
        RunnerCmd::Show { name } => show(out, name),
        RunnerCmd::DialStdio => dial_stdio(),
    };
    result.unwrap_or_else(|err| {
        out.error(&err);
        if err.message.starts_with("invalid runner name") {
            2
        } else {
            1
        }
    })
}

/// The far end of `ssh host rig runner dial-stdio`: make sure this host's
/// runtime is up, then bridge stdio to its socket.
fn dial_stdio() -> Result<i32, RigError> {
    let paths = Paths::from_env();
    let socket = rig_core::runner::runtime_socket_path(paths.data_dir());
    if !socket.exists() {
        crate::runtime::supervisor::background(&paths, None, None)?;
    }
    #[cfg(unix)]
    {
        crate::runtime::ssh::dial_stdio(&socket)?;
        Ok(0)
    }
    #[cfg(not(unix))]
    {
        let _ = socket;
        Err(RigError::new("dial-stdio needs a Unix socket"))
    }
}

/// `https://` unless the value names a scheme; a bare host is the common case.
pub fn normalize_url(raw: &str) -> String {
    let raw = raw.trim().trim_end_matches('/');
    if raw.contains("://") {
        raw.to_string()
    } else if raw.contains('@') {
        // `me@box`: SSH, like `ssh me@box`.
        format!("ssh://{raw}")
    } else {
        format!("https://{raw}")
    }
}

fn check_name(name: &str) -> Result<(), RigError> {
    let ok = !name.is_empty()
        && name != "local"
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !name.starts_with('.');
    if ok {
        Ok(())
    } else {
        Err(RigError::new(format!(
            "invalid runner name '{name}': use letters, digits, '-', '_' or '.' (and not 'local')"
        )))
    }
}

/// Pin the runner, log in, save it. Returns the endpoint to use.
pub fn add(
    out: &Output,
    name: &str,
    url: &str,
    token: Option<&str>,
    make_default: bool,
) -> Result<RuntimeEndpoint, RigError> {
    check_name(name)?;
    let paths = Paths::from_env();
    let url = normalize_url(url);
    let anonymous = RuntimeClient::new(endpoint_for(&url, ""))?;
    let known = match block_on(anonymous.well_known()) {
        Ok(known) => Some(known),
        Err(err) if token.is_some() => {
            eprintln!(
                "rig: warning: {} — saving it without a pinned identity",
                err.message
            );
            None
        }
        Err(err) => return Err(err),
    };
    if let (Some(pinned), Some(known)) = (
        book::load(&paths).get(name).and_then(|r| r.did.clone()),
        &known,
    ) {
        if pinned != known.did {
            return Err(RigError::with_hint(
                format!(
                    "runner '{name}' at {url} presents {}, not the {pinned} it was added with",
                    known.did
                ),
                format!(
                    "if it was reinstalled on purpose, `rig runner rm {name}` and add it again"
                ),
            ));
        }
    }
    let ssh = crate::runtime::ssh::is_ssh_url(&url);
    let token = match token {
        Some(token) => token.to_string(),
        // The SSH connection is the credential: the host's sshd trusts its own
        // user, the built-in server the key bound at an HTTPS login.
        None if ssh => String::new(),
        None => {
            let granted = device_login(out, &anonymous)?;
            if let Some(known) = &known {
                if granted.runner.did != known.did {
                    return Err(RigError::new(format!(
                        "the login was answered by {}, not by {} that {url} named; nothing was saved",
                        granted.runner.did, known.did
                    )));
                }
            }
            granted.token
        }
    };
    let endpoint = endpoint_for(&url, &token);
    let authed = RuntimeClient::new(endpoint.clone())?;
    block_on(authed.list()).map_err(|err| {
        RigError::new(format!(
            "{url} refused the token ({}); nothing was saved",
            err.message
        ))
    })?;
    if !ssh {
        if let Some(address) = known.as_ref().and_then(|k| k.ssh.as_deref()) {
            bind_ssh_key(&authed, &url, address, name);
        }
    }
    let saved = book::add(
        &paths,
        SavedRunner {
            name: name.to_string(),
            url: url.clone(),
            token,
            did: known.as_ref().map(|k| k.did.clone()),
        },
        make_default,
    )?;
    let is_default = book::load(&paths).default.as_deref() == Some(name);
    if out.json {
        out.print_json(&serde_json::json!({
            "name": saved.name,
            "url": saved.url,
            "did": saved.did,
            "default": is_default,
        }));
    } else {
        eprintln!(
            "rig: runner {} → {}{}{}",
            saved.name,
            saved.url,
            saved
                .did
                .as_deref()
                .map(|did| format!(" ({})", short_did(did)))
                .unwrap_or_default(),
            if is_default { " (default)" } else { "" }
        );
    }
    Ok(endpoint)
}

/// The device grant, from the CLI's side: show the code, open the page when
/// there is a browser to open it in, poll until approved.
fn device_login(
    out: &Output,
    client: &RuntimeClient,
) -> Result<crate::runtime::client::DeviceGranted, RigError> {
    let started = block_on(client.device_authorize(&client_label()))?;
    if !out.quiet {
        eprintln!(
            "rig: to log in, open {}\n     and confirm the code {}",
            started.verification_uri, started.user_code
        );
    }
    if std::io::stderr().is_terminal() {
        open_browser(&started.verification_uri_complete);
    }
    let deadline = Instant::now() + Duration::from_secs(started.expires_in.max(1));
    let interval = Duration::from_secs(started.interval.max(1));
    loop {
        if Instant::now() > deadline {
            return Err(RigError::new(
                "the login code expired before it was approved; run it again",
            ));
        }
        std::thread::sleep(interval);
        if let Some(granted) = block_on(client.device_token(&started.device_code))? {
            return Ok(granted);
        }
    }
}

/// Who is asking, as the approval page shows it.
fn client_label() -> String {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty());
    match host {
        Some(host) => format!("rig on {host}"),
        None => "rig".to_string(),
    }
}

fn open_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn short_did(did: &str) -> String {
    match did.strip_prefix("did:key:") {
        Some(key) if key.len() > 12 => format!("did:key:{}…{}", &key[..6], &key[key.len() - 4..]),
        _ => did.to_string(),
    }
}

fn ls(out: &Output) -> Result<i32, RigError> {
    let book = book::load(&Paths::from_env());
    if out.json {
        out.print_json(&serde_json::json!({
            "default": book.default,
            "runners": book.runners.iter().map(|r| serde_json::json!({
                "name": r.name,
                "url": r.url,
                "did": r.did,
            })).collect::<Vec<_>>(),
        }));
        return Ok(0);
    }
    if book.runners.is_empty() {
        out.human("(no runners; `local` is always available — add one with `rig runner add <name> <url>`)");
        return Ok(0);
    }
    for runner in &book.runners {
        let mark = if book.default.as_deref() == Some(runner.name.as_str()) {
            "*"
        } else {
            " "
        };
        out.human(&format!(
            "{mark} {}  {}  {}",
            runner.name,
            runner.url,
            runner
                .did
                .as_deref()
                .map(short_did)
                .unwrap_or_else(|| "(no identity)".into())
        ));
    }
    Ok(0)
}

fn rm(out: &Output, name: &str, keep_token: bool) -> Result<i32, RigError> {
    let removed = book::remove(&Paths::from_env(), name)?;
    let mut revoked = false;
    if !keep_token {
        // A durable token's id is a prefix of its hash, so the token can
        // revoke itself without the runner listing anything.
        let id = hex_prefix(&Sha256::digest(removed.token.as_bytes()), 8);
        if let Ok(client) = RuntimeClient::new(endpoint_for(&removed.url, &removed.token)) {
            revoked = block_on(client.revoke_token(&id)).unwrap_or(false);
        }
    }
    if out.json {
        out.print_json(&serde_json::json!({ "name": removed.name, "revoked": revoked }));
    } else {
        eprintln!(
            "rig: removed runner {}{}",
            removed.name,
            if revoked {
                " and revoked its token"
            } else if keep_token {
                ""
            } else {
                " (its token was not revoked: the runner was unreachable, or the token is not one it issued)"
            }
        );
    }
    Ok(0)
}

fn show(out: &Output, name: &str) -> Result<i32, RigError> {
    let paths = Paths::from_env();
    let book = book::load(&paths);
    let Some(runner) = book.get(name).cloned() else {
        return Err(crate::runtime::endpoint::unknown_runner(&paths, name));
    };
    let client = RuntimeClient::new(endpoint_for(&runner.url, &runner.token))?;
    let known = block_on(client.well_known());
    let sessions = block_on(client.list()).map(|s| s.len());
    let changed = matches!((&known, &runner.did), (Ok(k), Some(pinned)) if &k.did != pinned);
    if out.json {
        out.print_json(&serde_json::json!({
            "name": runner.name,
            "url": runner.url,
            "did": runner.did,
            "presents": known.as_ref().ok().map(|k| k.did.clone()),
            "version": known.as_ref().ok().map(|k| k.version.clone()),
            "sessions": sessions.as_ref().ok(),
            "default": book.default.as_deref() == Some(name),
        }));
    } else {
        out.human(&format!("{}  {}", runner.name, runner.url));
        match (&known, &runner.did) {
            (Ok(k), Some(pinned)) if &k.did == pinned => {
                out.human(&format!("  identity: {pinned} (pinned, matches)"))
            }
            (Ok(k), Some(pinned)) => out.human(&format!(
                "  identity: CHANGED — pinned {pinned}, now presents {}",
                k.did
            )),
            (Ok(k), None) => out.human(&format!("  identity: {} (not pinned)", k.did)),
            (Err(err), _) => out.human(&format!("  identity: unknown ({})", err.message)),
        }
        if let Ok(k) = &known {
            out.human(&format!("  version:  {}", k.version));
        }
        match &sessions {
            Ok(n) => out.human(&format!("  sessions: {n}")),
            Err(err) => out.human(&format!("  sessions: unreachable ({})", err.message)),
        }
    }
    Ok(if changed { 1 } else { 0 })
}

fn hex_prefix(bytes: &[u8], n: usize) -> String {
    bytes.iter().take(n).map(|b| format!("{b:02x}")).collect()
}

/// A runner the address names but the book lacks. In a terminal, offer to add
/// it and carry on; elsewhere, say the exact command.
/// The runner runs the built-in SSH server: let this user's public key log in
/// as the token just saved. Best effort — HTTPS keeps working without it.
fn bind_ssh_key(client: &RuntimeClient, url: &str, advertised: &str, name: &str) {
    let Some((file, key)) = ssh_public_key() else {
        return;
    };
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let address = match advertised.split_once(':') {
        Some(("", port)) => format!("{host}:{port}"),
        _ => advertised.to_string(),
    };
    let label = format!("rig runner add {name}");
    match block_on(client.add_ssh_key(&key, &label)) {
        Ok(()) => eprintln!(
            "rig: {} logs in to ssh://{address} (`--runtime ssh://{address}`)",
            file.display()
        ),
        Err(err) => eprintln!(
            "rig: warning: the runner did not take {}: {}",
            file.display(),
            err.message
        ),
    }
}

/// `RIG_SSH_KEY`, else the first of `~/.ssh/id_{ed25519,ecdsa,rsa}.pub`.
fn ssh_public_key() -> Option<(std::path::PathBuf, String)> {
    let candidates: Vec<std::path::PathBuf> = match std::env::var_os("RIG_SSH_KEY") {
        Some(path) => vec![std::path::PathBuf::from(path)],
        None => {
            let ssh = std::path::PathBuf::from(std::env::var_os("HOME")?).join(".ssh");
            ["id_ed25519.pub", "id_ecdsa.pub", "id_rsa.pub"]
                .iter()
                .map(|name| ssh.join(name))
                .collect()
        }
    };
    candidates.into_iter().find_map(|path| {
        let key = std::fs::read_to_string(&path).ok()?.trim().to_string();
        (!key.is_empty()).then_some((path, key))
    })
}

pub fn add_unknown(
    out: &Output,
    name: &str,
    url_hint: Option<&str>,
) -> Result<RuntimeEndpoint, (RigError, i32)> {
    let hint_url = url_hint
        .map(normalize_url)
        .unwrap_or_else(|| "<https://…>".to_string());
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if !interactive {
        return Err((
            RigError::with_hint(
                format!("runner '{name}' isn't set up"),
                format!(
                    "rig runner add {name} {hint_url}  (or set RIG_RUNNER_{}=<url>)",
                    name.to_ascii_uppercase().replace(['-', '.'], "_")
                ),
            ),
            2,
        ));
    }
    let url = match url_hint {
        Some(url) => {
            eprint!(
                "Runner '{name}' isn't set up. Log in to {} now? [Y/n] ",
                normalize_url(url)
            );
            let _ = std::io::stderr().flush();
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            if matches!(answer.trim(), "n" | "N" | "no") {
                return Err((RigError::new("cancelled"), 130));
            }
            url.to_string()
        }
        None => {
            eprint!("Runner '{name}' isn't set up. URL (https://…): ");
            let _ = std::io::stderr().flush();
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            let answer = answer.trim().to_string();
            if answer.is_empty() {
                return Err((RigError::new("cancelled"), 130));
            }
            answer
        }
    };
    let name = if check_name(name).is_ok() {
        name.to_string()
    } else {
        book::default_name_for_url(&normalize_url(&url))
    };
    add(out, &name, &url, None, false).map_err(|e| (e, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_host_means_https() {
        assert_eq!(normalize_url("rig.acme.dev"), "https://rig.acme.dev");
        assert_eq!(
            normalize_url("http://127.0.0.1:7444/"),
            "http://127.0.0.1:7444"
        );
    }

    #[test]
    fn local_is_not_a_name_a_runner_can_take() {
        assert!(check_name("local").is_err());
        assert!(check_name("prod").is_ok());
        assert!(check_name("rig.acme.dev").is_ok());
        assert!(check_name("../x").is_err());
    }

    #[test]
    fn a_durable_token_id_is_its_hash_prefix() {
        let id = hex_prefix(&Sha256::digest(b"secret"), 8);
        assert_eq!(id.len(), 16);
        assert!(id.starts_with("2bb80d53"));
    }
}

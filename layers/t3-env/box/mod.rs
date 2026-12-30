//! T3 Code on a rig box: what `rig box setup --with t3-env` adds to the runtime.
//!
//! T3 Code runs beside the runtime as the same user, and its "Rig" provider
//! starts `rig acp` against it. These steps are compiled into `rig`
//! (`rig-cli/src/rigbox/addon.rs`), because they change the user's own machine:
//! code from an image never runs outside a session's sandbox. NixOS hosts use
//! `module.nix` next to this file. Design:
//! `docs/superpowers/specs/2026-12-19-rig-box-design.md`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::rigbox::addon::{AddOn, Settings};
use crate::rigbox::step::{
    capture_stdout, home, host_name, line, rig_binary, run_attached, user_name, Prompt, Setup,
    State, StepStatus,
};
use crate::rigbox::{scoped_token, unit};

mod settings;

use settings::Seed;

/// The T3 release `rig box setup` installs unless told otherwise: the nightly
/// the box was set up against (GitHub tag `v0.1.17-nightly.20261219.6451`).
const T3_PINNED_VERSION: &str = "0.1.17-nightly.20261219.6451";
const T3_INSTALLER: &str = "https://t3.codes/install.sh";
const T3_DEFAULT_PORT: u16 = 3773;

struct Options {
    /// Hostname for the direct URL route: prints a Caddy site for it.
    hostname: Option<String>,
    /// The T3 account asked to add the host through T3 Connect.
    connect_for: Option<String>,
    /// The version to install when `t3` is missing, or `latest`.
    version: String,
}

impl Options {
    fn from(settings: &Settings) -> Self {
        let get = |key: &str| settings.get(key).cloned();
        Self {
            hostname: get("hostname"),
            connect_for: get("connect-for"),
            version: get("version").unwrap_or_else(|| T3_PINNED_VERSION.into()),
        }
    }
}

pub struct T3Env;

impl AddOn for T3Env {
    fn name(&self) -> &'static str {
        "t3-env"
    }

    fn settings(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("hostname", "a hostname for T3: prints a Caddy site for it"),
            (
                "connect-for",
                "ask this T3 account to add the host (`t3 connect --for`)",
            ),
            (
                "version",
                "the T3 version to install when `t3` is missing, or `latest`",
            ),
        ]
    }

    fn steps(&self) -> usize {
        4
    }

    /// Setup pointed this host's T3 at the box runtime before.
    fn present(&self) -> bool {
        let env = settings::service_env_path(&settings::t3_home());
        let url = unit::runtime_url(unit::port());
        service_env_current(&env, &[("RIG_RUNTIME_URL", &url)])
    }

    fn setup(&self, setup: &Setup, given: &Settings, runtime: State) -> Vec<State> {
        let opts = Options::from(given);
        let (t3_state, t3) = step_t3(setup, &opts.version, runtime);
        vec![
            t3_state,
            step_browser(setup, t3.as_deref()),
            step_provider(setup, t3.as_deref()),
            step_routes(setup, &opts, t3.as_deref()),
        ]
    }

    fn status(&self) -> Vec<StepStatus> {
        status()
    }
}

// ---- T3 Code ---------------------------------------------------------------

fn find_t3() -> Option<PathBuf> {
    if let Some(found) = rig_nix::bin::which_on_path("t3") {
        return Some(found);
    }
    let bin_dir = crate::core::env::env_first(&["T3CODE_INSTALL_BIN_DIR"])
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/bin"));
    let candidate = bin_dir.join("t3");
    candidate.exists().then_some(candidate)
}

fn t3_version(t3: &Path) -> Option<(u64, u64, u64)> {
    capture_stdout(t3, &["--version"]).and_then(|text| settings::parse_t3_version(&text))
}

/// `t3 status --json` → `service.installed`.
fn t3_service_installed(t3: &Path) -> Option<bool> {
    let text = capture_stdout(t3, &["status", "--json"])?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("service")
        .and_then(|service| service.get("installed"))
        .and_then(serde_json::Value::as_bool)
}

fn install_t3(out: &Output, prompt: &Prompt, version: &str) -> Option<PathBuf> {
    let installer = crate::core::env::env_first(&["RIG_BOX_T3_INSTALLER"])
        .unwrap_or_else(|| T3_INSTALLER.to_string());
    let pinned = version != "latest";
    let shown = if pinned {
        format!("curl -fsSL {installer} | T3CODE_VERSION={version} sh")
    } else {
        format!("curl -fsSL {installer} | sh")
    };
    if !prompt.confirm(
        out,
        &format!("Install T3 Code with the official installer ({shown})?"),
    ) {
        return None;
    }
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg("curl -fsSL \"$RIG_BOX_T3_INSTALLER_URL\" | sh")
        .env("RIG_BOX_T3_INSTALLER_URL", &installer)
        .stdin(Stdio::null());
    if pinned {
        cmd.env("T3CODE_VERSION", version);
    }
    if !run_attached(out, cmd, &shown) {
        return None;
    }
    find_t3()
}

/// The box runtime and the files of its two tokens, as setup and
/// `rig box token` use them.
fn t3_token_target() -> scoped_token::Target {
    let paths = Paths::from_env();
    scoped_token::Target {
        url: unit::runtime_url(unit::port()),
        admin_token_file: unit::admin_token_path(&paths),
        token_file: unit::token_path(&paths),
        holder: "T3".into(),
        label: format!("t3 on {}", host_name()),
    }
}

/// The entries T3's service needs so the `rig acp` it starts reaches the box
/// runtime with T3's scoped token, or `None` before one was minted.
fn t3_runtime_env() -> Option<[(&'static str, String); 2]> {
    let token = unit::read_token(&unit::token_path(&Paths::from_env()))
        .filter(|token| scoped_token::is_jwt(token))?;
    Some([
        ("RIG_RUNTIME_URL", unit::runtime_url(unit::port())),
        ("RIG_RUNTIME_TOKEN", token),
    ])
}

/// How long setup waits for the runtime before it checks T3's token:
/// `RIG_BOX_RUNTIME_WAIT_SECS`, else [`scoped_token::DEFAULT_WAIT`] when setup
/// left the runtime running and two seconds when it did not.
fn runtime_wait(runtime: State) -> std::time::Duration {
    crate::core::env::env_first(&["RIG_BOX_RUNTIME_WAIT_SECS"])
        .and_then(|secs| secs.trim().parse().ok())
        .map(std::time::Duration::from_secs)
        .unwrap_or(if runtime == State::Ok {
            scoped_token::DEFAULT_WAIT
        } else {
            std::time::Duration::from_secs(2)
        })
}

/// T3's scoped token: kept when the runtime accepts it, minted (after asking)
/// otherwise. `Err` is the state the step ends in when there is none.
fn ensure_t3_token(out: &Output, prompt: &Prompt, runtime: State) -> Result<(), State> {
    let target = t3_token_target();
    let not_ready = if runtime == State::Ok {
        State::Blocked
    } else {
        State::Todo
    };
    let Some(admin) = unit::read_token(&target.admin_token_file) else {
        line(
            out,
            "no box runtime token yet, so T3 cannot be pointed at the runtime",
        );
        return Err(State::Todo);
    };
    if let Err(err) = scoped_token::wait_healthy(&target.url, runtime_wait(runtime)) {
        line(out, &format!("cannot check T3's token: {}", err.message));
        return Err(not_ready);
    }
    let current = unit::read_token(&target.token_file);
    let reason = match scoped_token::check(&target, current.as_deref(), &admin) {
        Ok(scoped_token::Check::Valid) => {
            line(
                out,
                &format!(
                    "{} holds T3's token ({}), and the runtime accepts it",
                    target.token_file.display(),
                    scoped_token::SCOPES.join(", ")
                ),
            );
            return Ok(());
        }
        Ok(scoped_token::Check::Mint(reason)) => reason,
        Err(err) => {
            line(
                out,
                &format!("failed: cannot check T3's token: {}", err.message),
            );
            return Err(State::Blocked);
        }
    };
    line(out, &reason);
    if !prompt.confirm(
        out,
        &format!(
            "Mint a token for T3 ({}) into {}?",
            scoped_token::SCOPES.join(", "),
            target.token_file.display()
        ),
    ) {
        return Err(State::Todo);
    }
    match scoped_token::ensure(&target, std::time::Duration::ZERO) {
        Ok(outcome) => {
            line(
                out,
                &format!(
                    "minted T3's token {} into {}",
                    outcome.id.as_deref().unwrap_or(""),
                    target.token_file.display()
                ),
            );
            if let Some(replaced) = scoped_token::describe_replaced(&outcome) {
                line(out, &replaced);
            }
            Ok(())
        }
        Err(err) => {
            line(
                out,
                &format!("failed: cannot mint T3's token: {}", err.message),
            );
            Err(State::Blocked)
        }
    }
}

fn service_env_current(path: &Path, entries: &[(&str, &str)]) -> bool {
    let contents = std::fs::read_to_string(path).unwrap_or_default();
    settings::service_env_has(&contents, entries)
}

/// Write the runtime entries into T3's `service.env` (mode 0600: it holds the
/// token). Returns whether the file changed.
fn write_service_env(path: &Path, entries: &[(&str, &str)]) -> std::io::Result<bool> {
    let contents = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let Some(next) = settings::upsert_service_env(&contents, entries) else {
        return Ok(false);
    };
    crate::core::atomic::write_private(path, next)?;
    Ok(true)
}

fn step_t3(setup: &Setup, version: &str, runtime: State) -> (State, Option<PathBuf>) {
    let (out, prompt) = (setup.out, setup.prompt);
    setup.header("T3 Code: install and background service");
    let t3 = match find_t3() {
        Some(t3) => {
            line(out, &format!("t3 found at {}", t3.display()));
            t3
        }
        None => {
            line(out, "t3 is not installed");
            match install_t3(out, prompt, version) {
                Some(t3) => t3,
                None => return (State::Todo, None),
            }
        }
    };
    match capture_stdout(&t3, &["--version"]) {
        Some(text) if !text.is_empty() => line(out, &text),
        _ => line(out, "t3 --version did not answer"),
    }

    // The runtime's URL and T3's scoped token in the server's environment, as
    // the NixOS module gives `t3 serve`: every `rig acp` T3 starts inherits
    // them.
    let mut state = State::Ok;
    let mut env_changed = false;
    let env_path = settings::service_env_path(&settings::t3_home());
    let token_state = ensure_t3_token(out, prompt, runtime);
    match t3_runtime_env().filter(|_| token_state.is_ok()) {
        None => {
            state = token_state.err().unwrap_or(State::Todo);
        }
        Some(entries) => {
            let entries: Vec<(&str, &str)> =
                entries.iter().map(|(k, v)| (*k, v.as_str())).collect();
            if service_env_current(&env_path, &entries) {
                line(
                    out,
                    &format!(
                        "{} points T3's server at {}",
                        env_path.display(),
                        unit::runtime_url(unit::port())
                    ),
                );
            } else if prompt.confirm(
                out,
                &format!(
                    "Set RIG_RUNTIME_URL and RIG_RUNTIME_TOKEN in {} (T3's server environment)?",
                    env_path.display()
                ),
            ) {
                match write_service_env(&env_path, &entries) {
                    Ok(changed) => {
                        env_changed = changed;
                        line(out, &format!("wrote {}", env_path.display()));
                    }
                    Err(err) => {
                        line(
                            out,
                            &format!("failed: cannot write {}: {err}", env_path.display()),
                        );
                        state = State::Blocked;
                    }
                }
            } else {
                state = State::Todo;
            }
        }
    }

    if t3_service_installed(&t3) == Some(true) {
        line(
            out,
            "T3's background service is installed (`t3 service status` for details)",
        );
        if env_changed {
            let shown = format!("{} service restart", t3.display());
            if !prompt.confirm(
                out,
                &format!(
                    "Restart T3's service so it reads service.env ({shown}; running agent turns stop)?"
                ),
            ) {
                return (State::Todo, Some(t3));
            }
            let mut cmd = Command::new(&t3);
            cmd.args(["service", "restart"]).stdin(Stdio::null());
            if !run_attached(out, cmd, &shown) {
                return (State::Blocked, Some(t3));
            }
        }
        return (state, Some(t3));
    }
    // --no-connect: Connect is the third route, opt-in (`--connect-for`), and
    // signing in here would open a browser. --no-lan: the routes reach T3 over
    // loopback (SSH forward, Caddy), so nothing else needs the port.
    let args = ["up", "--yes", "--no-connect", "--no-lan"];
    let shown = format!("{} {}", t3.display(), args.join(" "));
    if !prompt.confirm(
        out,
        &format!("Install and start T3's background service ({shown})?"),
    ) {
        return (State::Todo, Some(t3));
    }
    let mut cmd = Command::new(&t3);
    cmd.args(args).stdin(Stdio::null());
    if run_attached(out, cmd, &shown) {
        (state, Some(t3))
    } else {
        (State::Blocked, Some(t3))
    }
}

// ---- browser ---------------------------------------------------------------

fn browser_command(t3: &Path) -> String {
    // sudo resets the environment, so a moved T3 home goes on the command line.
    match crate::core::env::env_first(&["T3CODE_HOME"]) {
        Some(home) => format!("sudo {} browser setup --base-dir {home}", t3.display()),
        None => format!("sudo {} browser setup", t3.display()),
    }
}

fn step_browser(setup: &Setup, t3: Option<&Path>) -> State {
    let out = setup.out;
    setup.header("T3 preview browser (needs root, run it yourself)");
    let t3 = t3
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("t3"));
    line(
        out,
        "T3 streams previews from a headless Chromium on this host. Once, as root:",
    );
    line(out, &format!("  {}", browser_command(&t3)));
    line(
        out,
        "it allows Chrome's sandbox (AppArmor) and installs its libraries and fonts.",
    );
    State::Manual
}

// ---- T3 provider -----------------------------------------------------------

fn print_wizard_rows(out: &Output, rig: &Path) {
    line(
        out,
        "add it by hand: T3 Code → Settings → Providers → Add provider → Show more → Local ACP command",
    );
    for (label, value) in
        crate::acp::editor::t3_fields(&rig.to_string_lossy(), &["acp".to_string()])
    {
        line(out, &format!("  {label}: {value}"));
    }
}

/// Why rig will not write T3's settings, or `None` when it may.
fn seed_guard(t3: Option<&Path>) -> Option<String> {
    let Some(t3) = t3 else {
        return Some("t3 is not installed".into());
    };
    match t3_version(t3) {
        None => Some("t3 --version did not answer with a version".into()),
        Some(version) if !settings::version_tested(version) => Some(format!(
            "T3 {} is not a version rig was tested with ({} ≤ version < {})",
            settings::format_version(version),
            settings::format_version(settings::TESTED_MIN),
            settings::format_version(settings::TESTED_MAX),
        )),
        Some(_) => None,
    }
}

fn step_provider(setup: &Setup, t3: Option<&Path>) -> State {
    let (out, prompt) = (setup.out, setup.prompt);
    setup.header("T3 provider \"Rig\"");
    let rig = rig_binary();
    let path = settings::settings_path(&settings::t3_home());
    if settings::is_seeded(&path, &rig.to_string_lossy()) {
        line(
            out,
            &format!(
                "{} has providerInstances.rig → {} acp",
                path.display(),
                rig.display()
            ),
        );
        return State::Ok;
    }
    if let Some(reason) = seed_guard(t3) {
        line(out, &format!("not writing T3's settings: {reason}"));
        print_wizard_rows(out, &rig);
        return State::Manual;
    }
    if !prompt.confirm(
        out,
        &format!(
            "Add providerInstances.rig ({} acp) to {}?",
            rig.display(),
            path.display()
        ),
    ) {
        print_wizard_rows(out, &rig);
        return State::Todo;
    }
    match settings::seed_file(&path, &rig.to_string_lossy()) {
        Seed::Created => line(
            out,
            &format!("added the Rig provider to {}", path.display()),
        ),
        Seed::Updated => line(
            out,
            &format!("pointed the Rig provider in {} at this rig", path.display()),
        ),
        Seed::Unchanged => line(out, "the Rig provider was already there"),
        Seed::Refused(reason) => {
            line(out, &format!("left {} alone: {reason}", path.display()));
            print_wizard_rows(out, &rig);
            return State::Manual;
        }
    }
    line(
        out,
        "T3 reloads settings.json live; new threads list the box's agents under Rig",
    );
    State::Ok
}

// ---- routes ----------------------------------------------------------------

/// The port T3's server listens on: `server-runtime.json`, else the default.
fn t3_port() -> u16 {
    let path = settings::t3_home()
        .join("userdata")
        .join("server-runtime.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| value.get("port").and_then(serde_json::Value::as_u64))
        .and_then(|port| u16::try_from(port).ok())
        .unwrap_or(T3_DEFAULT_PORT)
}

pub fn caddy_snippet(hostname: &str, port: u16) -> String {
    format!("{hostname} {{\n    reverse_proxy 127.0.0.1:{port}\n}}\n")
}

fn step_routes(setup: &Setup, opts: &Options, t3: Option<&Path>) -> State {
    let (out, prompt) = (setup.out, setup.prompt);
    setup.header("routes to this box");
    let t3_shown = t3
        .map(|t3| t3.display().to_string())
        .unwrap_or_else(|| "t3".into());
    line(out, "SSH (T3 desktop):");
    line(
        out,
        &format!(
            "  Add environment → SSH → {}@{} (your sshd; the desktop and this host run the same T3 version)",
            user_name(),
            host_name()
        ),
    );
    line(out, "URL (desktop, app.t3.codes, mobile):");
    match &opts.hostname {
        Some(hostname) => {
            line(
                out,
                &format!("  Caddy site for {hostname} (ACME HTTP-01 needs ports 80 and 443 open):"),
            );
            for text in caddy_snippet(hostname, t3_port()).lines() {
                line(out, &format!("    {text}"));
            }
            line(
                out,
                &format!("  then `{t3_shown} pair` prints a pairing link for https://{hostname}"),
            );
        }
        None => line(
            out,
            "  rerun with --set hostname=<name> for a Caddy snippet; `t3 pair` prints the pairing link",
        ),
    }
    line(
        out,
        "T3 Connect (counts against your account's host limit):",
    );
    let Some(email) = &opts.connect_for else {
        line(
            out,
            &format!("  {t3_shown} connect --for <you@example.com>, then approve from a signed-in device"),
        );
        return State::Manual;
    };
    let Some(t3) = t3 else {
        line(
            out,
            "  t3 is not installed, so T3 Connect cannot be requested",
        );
        return State::Todo;
    };
    let shown = format!("{t3_shown} connect --for {email}");
    if !prompt.confirm(out, &format!("Ask {email} to add this host ({shown})?")) {
        return State::Todo;
    }
    let mut cmd = Command::new(t3);
    cmd.args(["connect", "--for", email]).stdin(Stdio::null());
    if run_attached(out, cmd, &shown) {
        line(
            out,
            "  approve the request from a device signed in as that account",
        );
        State::Manual
    } else {
        State::Blocked
    }
}

// ---- status ---------------------------------------------------------------

/// Whether T3's token is one the runtime accepts, and a word on it for
/// `rig box status`. A runtime that does not answer is not checked (and does
/// not fail the row: the runtime has a row of its own).
fn t3_token_status() -> (bool, String) {
    let target = t3_token_target();
    let Some(admin) = unit::read_token(&target.admin_token_file) else {
        return (false, "no administrative token".into());
    };
    if scoped_token::wait_healthy(&target.url, std::time::Duration::ZERO).is_err() {
        return (true, "T3 token not checked (runtime down)".into());
    }
    let current = unit::read_token(&target.token_file);
    match scoped_token::check(&target, current.as_deref(), &admin) {
        Ok(scoped_token::Check::Valid) => (true, "T3 token valid".into()),
        Ok(scoped_token::Check::Mint(reason)) => {
            (false, format!("T3 token needs minting: {reason}"))
        }
        Err(err) => (false, format!("T3 token not checked: {}", err.message)),
    }
}

fn status() -> Vec<StepStatus> {
    let mut rows = Vec::new();
    let t3 = find_t3();
    rows.push(match &t3 {
        None => StepStatus {
            step: "t3",
            state: State::Todo,
            detail: "t3 is not installed".into(),
        },
        Some(path) => {
            let version = capture_stdout(path, &["--version"])
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| "unknown version".into());
            let installed = t3_service_installed(path) == Some(true);
            let env_ok = t3_runtime_env().is_some_and(|entries| {
                let entries: Vec<(&str, &str)> =
                    entries.iter().map(|(k, v)| (*k, v.as_str())).collect();
                service_env_current(&settings::service_env_path(&settings::t3_home()), &entries)
            });
            let (token_ok, token) = t3_token_status();
            StepStatus {
                step: "t3",
                state: if installed && env_ok && token_ok {
                    State::Ok
                } else {
                    State::Todo
                },
                detail: format!(
                    "{} ({version}), background service {}, {token}, service.env {}",
                    path.display(),
                    if installed {
                        "installed"
                    } else {
                        "not installed"
                    },
                    if env_ok {
                        "points at the box runtime"
                    } else {
                        "does not point at the box runtime"
                    }
                ),
            }
        }
    });

    rows.push(StepStatus {
        step: "browser",
        state: State::Manual,
        detail: browser_command(t3.as_deref().unwrap_or(Path::new("t3"))),
    });

    let rig = rig_binary();
    let file = settings::settings_path(&settings::t3_home());
    rows.push(if settings::is_seeded(&file, &rig.to_string_lossy()) {
        StepStatus {
            step: "provider",
            state: State::Ok,
            detail: format!("{} has the Rig provider", file.display()),
        }
    } else {
        StepStatus {
            step: "provider",
            state: match seed_guard(t3.as_deref()) {
                Some(_) => State::Manual,
                None => State::Todo,
            },
            detail: match seed_guard(t3.as_deref()) {
                Some(reason) => format!("not seeded; {reason}"),
                None => format!(
                    "{} has no Rig provider for {}",
                    file.display(),
                    rig.display()
                ),
            },
        }
    });

    rows.push(StepStatus {
        step: "routes",
        state: State::Manual,
        detail: format!(
            "ssh {}@{}; T3 on 127.0.0.1:{}",
            user_name(),
            host_name(),
            t3_port()
        ),
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_caddy_snippet_proxies_one_hostname_to_loopback() {
        assert_eq!(
            caddy_snippet("t3.box.example.com", 3773),
            "t3.box.example.com {\n    reverse_proxy 127.0.0.1:3773\n}\n"
        );
    }
}

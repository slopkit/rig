//! `rig box setup` and `rig box status`: turn a non-NixOS Linux host into a rig
//! box (runtime and T3 Code side by side, T3's "Rig" provider pointed here).
//!
//! Every step checks first and is skipped when already done, says what it is
//! about to do, and asks before it changes anything (`--yes` answers for it;
//! without a terminal and without `--yes` nothing changes). Steps that need
//! root are printed, never run. NixOS hosts use the `services.rig-box` module
//! instead. Design: `docs/superpowers/specs/2026-12-19-rig-box-design.md`.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::core::version::RUNTIME_VERSION;
use crate::rigbox::t3_settings::{self, Seed};
use crate::rigbox::t3_token;
use crate::rigbox::{unit, userns};
use rig_core::acp_config;

/// The T3 release `rig box setup` installs unless told otherwise: the nightly
/// the box was set up against (GitHub tag `v0.1.17-nightly.20261219.6451`).
pub const T3_PINNED_VERSION: &str = "0.1.17-nightly.20261219.6451";
const T3_INSTALLER: &str = "https://t3.codes/install.sh";
const T3_DEFAULT_PORT: u16 = 3773;
const STEPS: usize = 7;

pub struct SetupOpts {
    pub yes: bool,
    pub agents: Vec<String>,
    pub hostname: Option<String>,
    pub connect_for: Option<String>,
    pub t3_version: String,
}

/// Where a step stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    /// Done: nothing to change.
    Ok,
    /// Not done yet; `rig box setup` would do it.
    Todo,
    /// A person has to do it (root, another device), or it is information.
    Manual,
    /// Broken: setup cannot fix it by itself.
    Blocked,
}

#[derive(Serialize)]
struct StepStatus {
    step: &'static str,
    state: State,
    detail: String,
}

struct Prompt {
    yes: bool,
    interactive: bool,
}

impl Prompt {
    fn new(yes: bool) -> Self {
        Self {
            yes,
            interactive: std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        }
    }

    /// Ask before a change. `--yes` answers yes; no terminal answers no.
    fn confirm(&self, out: &Output, question: &str) -> bool {
        if self.yes {
            out.human(&format!("  {question} yes (--yes)"));
            return true;
        }
        if !self.interactive {
            out.human(&format!(
                "  {question} skipped (no terminal; rerun with --yes)"
            ));
            return false;
        }
        eprint!("  {question} [y/N] ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return false;
        }
        matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    }
}

fn header(out: &Output, index: usize, title: &str) {
    out.human(&format!("\n[{index}/{STEPS}] {title}"));
}

fn line(out: &Output, text: &str) {
    out.human(&format!("  {text}"));
}

/// Run a command and keep its output; `None` when it cannot start.
fn capture(program: &Path, args: &[&str]) -> Option<std::process::Output> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()
}

fn capture_stdout(program: &Path, args: &[&str]) -> Option<String> {
    capture(program, args)
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Run a command with the terminal attached, so its own prompts and progress
/// show. Returns whether it succeeded.
fn run_attached(out: &Output, mut cmd: Command, shown: &str) -> bool {
    line(out, &format!("$ {shown}"));
    match cmd.status() {
        Ok(status) if status.success() => true,
        Ok(status) => {
            line(out, &format!("failed: {shown} exited with {status}"));
            false
        }
        Err(err) => {
            line(out, &format!("failed: cannot run {shown}: {err}"));
            false
        }
    }
}

fn rig_binary() -> PathBuf {
    std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .unwrap_or_else(|_| PathBuf::from("rig"))
}

fn home() -> PathBuf {
    PathBuf::from(crate::core::env::env_first(&["HOME"]).unwrap_or_else(|| "/".into()))
}

fn user_name() -> String {
    crate::core::env::env_first(&["USER", "LOGNAME"])
        .or_else(|| rig_nix::bin::which_on_path("id").and_then(|id| capture_stdout(&id, &["-un"])))
        .unwrap_or_else(|| "me".into())
}

fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "this-host".into())
}

// ---- 1. sandbox -------------------------------------------------------------

fn check_sandbox() -> (State, String, Vec<userns::Blocker>) {
    let Some(bwrap) = userns::find_bwrap() else {
        return (
            State::Blocked,
            "bubblewrap (bwrap) not found".into(),
            vec![userns::Blocker {
                what: "bwrap is not installed".into(),
                fix: vec![
                    "sudo apt-get install bubblewrap   # Debian, Ubuntu".into(),
                    "sudo dnf install bubblewrap       # Fedora, RHEL".into(),
                    "# or rerun rig's install.sh: it links nix-portable's static bwrap".into(),
                ],
            }],
        );
    };
    match userns::bwrap_works(&bwrap) {
        Ok(()) => (
            State::Ok,
            format!("{} runs in an unprivileged user namespace", bwrap.display()),
            Vec::new(),
        ),
        Err(stderr) => {
            let sysctls = userns::Sysctls::read(Path::new("/proc/sys"));
            let mut blockers = userns::diagnose(&sysctls, Some(&bwrap.to_string_lossy()));
            if blockers.is_empty() {
                blockers.push(userns::Blocker {
                    what: format!("bwrap failed: {stderr}"),
                    fix: vec!["# no sysctl explains it; check `dmesg` and the bwrap error".into()],
                });
            }
            (
                State::Blocked,
                format!("{} cannot create a user namespace", bwrap.display()),
                blockers,
            )
        }
    }
}

fn step_sandbox(out: &Output) -> State {
    header(
        out,
        1,
        "sandbox: bubblewrap and unprivileged user namespaces",
    );
    let (state, detail, blockers) = check_sandbox();
    line(out, &detail);
    for blocker in blockers {
        line(out, &format!("blocked: {}", blocker.what));
        line(out, "fix (as root, then rerun `rig box setup`):");
        for fix in blocker.fix {
            line(out, &format!("  {fix}"));
        }
    }
    state
}

// ---- 2. runtime service -----------------------------------------------------

struct Systemd {
    systemctl: PathBuf,
}

impl Systemd {
    /// `systemctl --user` with a reachable user manager.
    fn find() -> Option<Self> {
        let systemctl = rig_nix::bin::which_on_path("systemctl")?;
        let ok = capture(&systemctl, &["--user", "show-environment"])
            .is_some_and(|output| output.status.success());
        ok.then_some(Self { systemctl })
    }

    fn query(&self, verb: &str) -> String {
        capture(&self.systemctl, &["--user", verb, unit::UNIT_NAME])
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .unwrap_or_default()
    }

    fn run(&self, out: &Output, args: &[&str]) -> bool {
        let mut cmd = Command::new(&self.systemctl);
        cmd.arg("--user").args(args).stdin(Stdio::null());
        run_attached(out, cmd, &format!("systemctl --user {}", args.join(" ")))
    }
}

struct RuntimeUnit {
    path: PathBuf,
    /// The administrative token's file (`box-admin-token`).
    token_path: PathBuf,
    desired: String,
    current: bool,
    has_token: bool,
    enabled: bool,
    active: bool,
}

impl RuntimeUnit {
    fn done(&self) -> bool {
        self.current && self.has_token && self.enabled && self.active
    }
}

fn runtime_unit(systemd: &Systemd) -> RuntimeUnit {
    let path = unit::unit_path();
    let token_path = unit::admin_token_path(&Paths::from_env());
    let desired = unit::render(
        &rig_binary(),
        RUNTIME_VERSION,
        &token_path,
        unit::port(),
        &unit::carried_env(),
    );
    let current = std::fs::read_to_string(&path).is_ok_and(|text| text == desired);
    RuntimeUnit {
        has_token: unit::read_token(&token_path).is_some(),
        path,
        token_path,
        desired,
        current,
        enabled: systemd.query("is-enabled") == "enabled",
        active: systemd.query("is-active") == "active",
    }
}

/// `rig` in a shell on the box finds the runtime through `runtime.json`; an
/// exported URL also keeps it from looking for a TLS runtime of its own.
fn shell_hint(out: &Output) {
    line(
        out,
        &format!(
            "runtime at {} (administrative token in {}, which `rig` reads from runtime.json); for shells on this box add to your profile:",
            unit::runtime_url(unit::port()),
            unit::admin_token_path(&Paths::from_env()).display()
        ),
    );
    line(
        out,
        &format!(
            "  export RIG_RUNTIME_URL={}",
            unit::runtime_url(unit::port())
        ),
    );
}

/// `Some(true)` when lingering is on, `Some(false)` when off, `None` when
/// `loginctl` cannot say.
fn linger(user: &str) -> Option<bool> {
    let loginctl = rig_nix::bin::which_on_path("loginctl")?;
    let value = capture_stdout(
        &loginctl,
        &["show-user", user, "--property=Linger", "--value"],
    )?;
    match value.as_str() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn linger_hint(out: &Output) {
    let user = user_name();
    match linger(&user) {
        Some(true) => line(out, "lingering is on: user services start at boot"),
        Some(false) => {
            line(
                out,
                "lingering is off: the runtime and T3 stop when you log out. Enable it (as root):",
            );
            line(out, &format!("  sudo loginctl enable-linger {user}"));
        }
        None => line(
            out,
            &format!(
                "could not read lingering; to keep user services up after logout: sudo loginctl enable-linger {user}"
            ),
        ),
    }
}

fn step_runtime(out: &Output, prompt: &Prompt) -> State {
    header(out, 2, "runtime: systemd user service");
    let Some(systemd) = Systemd::find() else {
        line(
            out,
            "no systemd user manager (`systemctl --user` does not answer).",
        );
        line(
            out,
            "start the runtime by hand with `rig runtime start`; it does not survive a reboot.",
        );
        return State::Manual;
    };
    let unit_state = runtime_unit(&systemd);
    if unit_state.done() {
        line(
            out,
            &format!(
                "{} is current, enabled and active",
                unit_state.path.display()
            ),
        );
        shell_hint(out);
        linger_hint(out);
        return State::Ok;
    }
    let paths = Paths::from_env();
    let pid_file = paths.runtime_pid_path();
    let stray = !unit_state.active && pid_file.exists();
    let mut question = format!(
        "Write {} and start {}?",
        unit_state.path.display(),
        unit::UNIT_NAME
    );
    if stray {
        question = format!(
            "Stop the background runtime rig started outside systemd ({}), write {} and start {}?",
            pid_file.display(),
            unit_state.path.display(),
            unit::UNIT_NAME
        );
    }
    if !prompt.confirm(out, &question) {
        return State::Todo;
    }
    if stray {
        line(
            out,
            "stopping the background runtime (it drains its sessions first)",
        );
        let endpoint = crate::runtime::connect::read(&paths)
            .map(|connect| crate::runtime::endpoint::RuntimeEndpoint {
                base_url: connect.url,
                token: connect.token,
                insecure_tls: connect.insecure_tls.unwrap_or(true),
            })
            .unwrap_or_else(|| crate::runtime::endpoint::RuntimeEndpoint {
                base_url: "https://127.0.0.1:7443".into(),
                token: "dev".into(),
                insecure_tls: true,
            });
        crate::runtime::supervisor::stop_and_wait(&paths, &endpoint);
    }
    let mut current = unit_state.current;
    match unit::ensure_admin_token(&unit_state.token_path, &unit::token_path(&paths)) {
        Ok((_, unit::AdminToken::Generated)) => {
            line(
                out,
                &format!("generated {}", unit_state.token_path.display()),
            );
            // A running runtime still has the old token.
            current = false;
        }
        Ok((_, unit::AdminToken::Moved)) => line(
            out,
            &format!(
                "moved the administrative token to {}; T3 gets a scoped token in step 3",
                unit_state.token_path.display()
            ),
        ),
        Ok((_, unit::AdminToken::Kept)) => {}
        Err(err) => {
            line(
                out,
                &format!(
                    "failed: cannot write {}: {err}",
                    unit_state.token_path.display()
                ),
            );
            return State::Blocked;
        }
    }
    let mut ok = true;
    if !unit_state.current {
        if let Err(err) = crate::core::atomic::write(&unit_state.path, &unit_state.desired) {
            line(
                out,
                &format!("failed: cannot write {}: {err}", unit_state.path.display()),
            );
            return State::Blocked;
        }
        line(out, &format!("wrote {}", unit_state.path.display()));
        ok &= systemd.run(out, &["daemon-reload"]);
    }
    if !unit_state.enabled {
        ok &= systemd.run(out, &["enable", unit::UNIT_NAME]);
    }
    // A changed unit (another rig version or path) replaces the running one.
    let verb = if unit_state.active {
        "restart"
    } else {
        "start"
    };
    if !unit_state.active || !current {
        ok &= systemd.run(out, &[verb, unit::UNIT_NAME]);
    }
    shell_hint(out);
    linger_hint(out);
    if ok {
        State::Ok
    } else {
        State::Blocked
    }
}

// ---- 3. T3 Code ---------------------------------------------------------------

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
    capture_stdout(t3, &["--version"]).and_then(|text| t3_settings::parse_t3_version(&text))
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
fn t3_token_target() -> t3_token::Target {
    let paths = Paths::from_env();
    t3_token::Target {
        url: unit::runtime_url(unit::port()),
        admin_token_file: unit::admin_token_path(&paths),
        token_file: unit::token_path(&paths),
        label: t3_token::label(&host_name()),
    }
}

/// The entries T3's service needs so the `rig acp` it starts reaches the box
/// runtime with T3's scoped token, or `None` before one was minted.
fn t3_runtime_env() -> Option<[(&'static str, String); 2]> {
    let token = unit::read_token(&unit::token_path(&Paths::from_env()))
        .filter(|token| t3_token::is_jwt(token))?;
    Some([
        ("RIG_RUNTIME_URL", unit::runtime_url(unit::port())),
        ("RIG_RUNTIME_TOKEN", token),
    ])
}

/// How long setup waits for the runtime before it checks T3's token:
/// `RIG_BOX_RUNTIME_WAIT_SECS`, else [`t3_token::DEFAULT_WAIT`] when step 2
/// left the runtime running and two seconds when it did not.
fn runtime_wait(runtime: State) -> std::time::Duration {
    crate::core::env::env_first(&["RIG_BOX_RUNTIME_WAIT_SECS"])
        .and_then(|secs| secs.trim().parse().ok())
        .map(std::time::Duration::from_secs)
        .unwrap_or(if runtime == State::Ok {
            t3_token::DEFAULT_WAIT
        } else {
            std::time::Duration::from_secs(2)
        })
}

/// T3's scoped token: kept when the runtime accepts it, minted (after asking)
/// otherwise. `Err` is the state step 3 ends in when there is none.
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
            "no box runtime token yet (step 2), so T3 cannot be pointed at the runtime",
        );
        return Err(State::Todo);
    };
    if let Err(err) = t3_token::wait_healthy(&target.url, runtime_wait(runtime)) {
        line(out, &format!("cannot check T3's token: {}", err.message));
        return Err(not_ready);
    }
    let current = unit::read_token(&target.token_file);
    let reason = match t3_token::check(&target.url, current.as_deref(), &admin) {
        Ok(t3_token::Check::Valid) => {
            line(
                out,
                &format!(
                    "{} holds T3's token ({}), and the runtime accepts it",
                    target.token_file.display(),
                    t3_token::SCOPES.join(", ")
                ),
            );
            return Ok(());
        }
        Ok(t3_token::Check::Mint(reason)) => reason,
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
            t3_token::SCOPES.join(", "),
            target.token_file.display()
        ),
    ) {
        return Err(State::Todo);
    }
    match t3_token::ensure(&target, std::time::Duration::ZERO) {
        Ok(outcome) => {
            line(
                out,
                &format!(
                    "minted T3's token {} into {}",
                    outcome.id.as_deref().unwrap_or(""),
                    target.token_file.display()
                ),
            );
            if let Some(replaced) = t3_token::describe_replaced(&outcome) {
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
    t3_settings::service_env_has(&contents, entries)
}

/// Write the runtime entries into T3's `service.env` (mode 0600: it holds the
/// token). Returns whether the file changed.
fn write_service_env(path: &Path, entries: &[(&str, &str)]) -> std::io::Result<bool> {
    let contents = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let Some(next) = t3_settings::upsert_service_env(&contents, entries) else {
        return Ok(false);
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::core::atomic::write(path, next)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(true)
}

fn step_t3(
    out: &Output,
    prompt: &Prompt,
    version: &str,
    runtime: State,
) -> (State, Option<PathBuf>) {
    header(out, 3, "T3 Code: install and background service");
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
    let env_path = t3_settings::service_env_path(&t3_settings::t3_home());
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

// ---- 4. browser ---------------------------------------------------------------

fn browser_command(t3: &Path) -> String {
    // sudo resets the environment, so a moved T3 home goes on the command line.
    match crate::core::env::env_first(&["T3CODE_HOME"]) {
        Some(home) => format!("sudo {} browser setup --base-dir {home}", t3.display()),
        None => format!("sudo {} browser setup", t3.display()),
    }
}

fn step_browser(out: &Output, t3: Option<&Path>) -> State {
    header(out, 4, "T3 preview browser (needs root, run it yourself)");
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

// ---- 5. [acp] agents --------------------------------------------------------

fn current_agents(path: &Path) -> Result<Option<Vec<String>>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => acp_config::configured_agents(&text).map_err(|err| err.message),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("cannot read {}: {err}", path.display())),
    }
}

fn describe_agents(agents: &Option<Vec<String>>) -> String {
    match agents {
        Some(list) => format!("[acp] agents = [{}]", list.join(", ")),
        None => {
            "[acp] agents is unset: the model picker offers every agent built or pulled here".into()
        }
    }
}

fn step_agents(out: &Output, prompt: &Prompt, wanted: &[String]) -> State {
    header(out, 5, "agents in T3's model picker");
    let path = acp_config::user_config_path();
    let current = match current_agents(&path) {
        Ok(current) => current,
        Err(err) => {
            line(out, &format!("failed: {err}"));
            return State::Blocked;
        }
    };
    if wanted.is_empty() {
        line(out, &describe_agents(&current));
        line(out, "set it with `rig box setup --agents a,b`");
        return State::Ok;
    }
    if current.as_deref() == Some(wanted) {
        line(
            out,
            &format!("{} ({})", describe_agents(&current), path.display()),
        );
        return State::Ok;
    }
    if !prompt.confirm(
        out,
        &format!(
            "Set [acp] agents = [{}] in {}?",
            wanted.join(", "),
            path.display()
        ),
    ) {
        return State::Todo;
    }
    match acp_config::write_agents(&path, wanted) {
        Ok(_) => {
            line(out, &format!("wrote {}", path.display()));
            State::Ok
        }
        Err(err) => {
            line(out, &format!("failed: {}", err.message));
            State::Blocked
        }
    }
}

// ---- 6. T3 provider -----------------------------------------------------------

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
        Some(version) if !t3_settings::version_tested(version) => Some(format!(
            "T3 {} is not a version rig was tested with ({} ≤ version < {})",
            t3_settings::format_version(version),
            t3_settings::format_version(t3_settings::TESTED_MIN),
            t3_settings::format_version(t3_settings::TESTED_MAX),
        )),
        Some(_) => None,
    }
}

fn step_provider(out: &Output, prompt: &Prompt, t3: Option<&Path>) -> State {
    header(out, 6, "T3 provider \"Rig\"");
    let rig = rig_binary();
    let path = t3_settings::settings_path(&t3_settings::t3_home());
    if t3_settings::is_seeded(&path, &rig.to_string_lossy()) {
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
    match t3_settings::seed_file(&path, &rig.to_string_lossy()) {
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

// ---- 7. routes ----------------------------------------------------------------

/// The port T3's server listens on: `server-runtime.json`, else the default.
fn t3_port() -> u16 {
    let path = t3_settings::t3_home()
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

fn step_routes(out: &Output, prompt: &Prompt, opts: &SetupOpts, t3: Option<&Path>) -> State {
    header(out, 7, "routes to this box");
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
            "  rerun with --hostname <name> for a Caddy snippet; `t3 pair` prints the pairing link",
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

// ---- commands -----------------------------------------------------------------

pub fn setup(out: &Output, opts: &SetupOpts) -> i32 {
    let prompt = Prompt::new(opts.yes);
    out.human(&format!(
        "rig box setup: this host as a T3 Code environment (rig {}, runtime {})",
        crate::core::version::BUILD_INFO.version,
        RUNTIME_VERSION
    ));
    let mut states = Vec::new();
    states.push(step_sandbox(out));
    let runtime = step_runtime(out, &prompt);
    states.push(runtime);
    let (t3_state, t3) = step_t3(out, &prompt, &opts.t3_version, runtime);
    states.push(t3_state);
    states.push(step_browser(out, t3.as_deref()));
    states.push(step_agents(out, &prompt, &opts.agents));
    states.push(step_provider(out, &prompt, t3.as_deref()));
    states.push(step_routes(out, &prompt, opts, t3.as_deref()));

    let blocked = states.iter().filter(|s| **s == State::Blocked).count();
    let todo = states.iter().filter(|s| **s == State::Todo).count();
    out.human("");
    if blocked > 0 {
        out.human(&format!(
            "{blocked} step(s) need a fix above; rerun `rig box setup` after it"
        ));
        1
    } else if todo > 0 {
        out.human(&format!(
            "{todo} step(s) skipped; rerun `rig box setup` (or with --yes) to do them"
        ));
        0
    } else {
        out.human("box ready. `rig box status` shows each step.");
        0
    }
}

/// Whether T3's token is one the runtime accepts, and a word on it for
/// `rig box status`. A runtime that does not answer is not checked (and does
/// not fail the row: step 2 reports the runtime).
fn t3_token_status() -> (bool, String) {
    let target = t3_token_target();
    let Some(admin) = unit::read_token(&target.admin_token_file) else {
        return (false, "no administrative token".into());
    };
    if t3_token::wait_healthy(&target.url, std::time::Duration::ZERO).is_err() {
        return (true, "T3 token not checked (runtime down)".into());
    }
    let current = unit::read_token(&target.token_file);
    match t3_token::check(&target.url, current.as_deref(), &admin) {
        Ok(t3_token::Check::Valid) => (true, "T3 token valid".into()),
        Ok(t3_token::Check::Mint(reason)) => (false, format!("T3 token needs minting: {reason}")),
        Err(err) => (false, format!("T3 token not checked: {}", err.message)),
    }
}

/// `rig box token`: make sure T3's token is one the runtime accepts, minting
/// and writing it when not. The NixOS module runs it as a oneshot between the
/// runtime and T3; setup does the same in step 3. Never prints the token.
pub fn token(out: &Output, opts: &TokenOpts) -> i32 {
    let mut target = t3_token_target();
    if let Some(url) = &opts.url {
        target.url = url.trim_end_matches('/').to_string();
    }
    if let Some(path) = &opts.admin_token_file {
        target.admin_token_file = path.clone();
    }
    if let Some(path) = &opts.token_file {
        target.token_file = path.clone();
    }
    if let Some(label) = &opts.label {
        target.label = label.clone();
    }
    let wait = std::time::Duration::from_secs(opts.wait_secs);
    match t3_token::ensure(&target, wait) {
        Ok(outcome) => {
            if out.json {
                out.print_json(&outcome);
            } else if outcome.changed() {
                out.human(&format!(
                    "minted T3's token {} into {} ({})",
                    outcome.id.as_deref().unwrap_or(""),
                    target.token_file.display(),
                    outcome.reason.as_deref().unwrap_or("")
                ));
                if let Some(replaced) = t3_token::describe_replaced(&outcome) {
                    out.human(&replaced);
                }
            } else {
                out.human(&format!(
                    "T3's token in {} is valid; kept",
                    target.token_file.display()
                ));
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

pub struct TokenOpts {
    pub url: Option<String>,
    pub admin_token_file: Option<PathBuf>,
    pub token_file: Option<PathBuf>,
    pub label: Option<String>,
    pub wait_secs: u64,
}

pub fn status(out: &Output) -> i32 {
    let mut rows = Vec::new();

    let (state, detail, blockers) = check_sandbox();
    let detail = if blockers.is_empty() {
        detail
    } else {
        format!(
            "{detail}: {}",
            blockers
                .iter()
                .map(|b| b.what.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        )
    };
    rows.push(StepStatus {
        step: "sandbox",
        state,
        detail,
    });

    rows.push(match Systemd::find() {
        None => StepStatus {
            step: "runtime",
            state: State::Manual,
            detail: "no systemd user manager".into(),
        },
        Some(systemd) => {
            let unit_state = runtime_unit(&systemd);
            let ok = unit_state.done();
            StepStatus {
                step: "runtime",
                state: if ok { State::Ok } else { State::Todo },
                detail: format!(
                    "{}: {}, {}, {}, {}, {}",
                    unit::UNIT_NAME,
                    unit::runtime_url(unit::port()),
                    if unit_state.has_token {
                        "token file present"
                    } else {
                        "no token file"
                    },
                    if unit_state.current {
                        "unit current"
                    } else {
                        "unit missing or outdated"
                    },
                    if unit_state.enabled {
                        "enabled"
                    } else {
                        "not enabled"
                    },
                    if unit_state.active {
                        "active"
                    } else {
                        "not active"
                    },
                ),
            }
        }
    });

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
                service_env_current(
                    &t3_settings::service_env_path(&t3_settings::t3_home()),
                    &entries,
                )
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

    let agents_path = acp_config::user_config_path();
    rows.push(match current_agents(&agents_path) {
        Ok(current) => StepStatus {
            step: "agents",
            state: State::Ok,
            detail: describe_agents(&current),
        },
        Err(err) => StepStatus {
            step: "agents",
            state: State::Blocked,
            detail: err,
        },
    });

    let rig = rig_binary();
    let settings = t3_settings::settings_path(&t3_settings::t3_home());
    rows.push(
        if t3_settings::is_seeded(&settings, &rig.to_string_lossy()) {
            StepStatus {
                step: "provider",
                state: State::Ok,
                detail: format!("{} has the Rig provider", settings.display()),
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
                        settings.display(),
                        rig.display()
                    ),
                },
            }
        },
    );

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

    if out.json {
        out.print_json(&rows);
    } else {
        for row in &rows {
            let state = match row.state {
                State::Ok => "ok",
                State::Todo => "todo",
                State::Manual => "manual",
                State::Blocked => "blocked",
            };
            out.human(&format!("{:<9} {:<8} {}", row.step, state, row.detail));
        }
    }
    if rows.iter().any(|row| row.state == State::Blocked) {
        1
    } else {
        0
    }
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

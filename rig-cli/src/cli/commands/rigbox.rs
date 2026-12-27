//! `rig box setup` and `rig box status`: turn a non-NixOS Linux host into a rig
//! box, a runtime that runs as a service. Add-ons put programs beside it
//! (`--with t3-env`: T3 Code, with its "Rig" provider pointed here); their
//! steps live with their layer, see [`crate::rigbox::addon`].
//!
//! Every step checks first and is skipped when already done, says what it is
//! about to do, and asks before it changes anything (`--yes` answers for it;
//! without a terminal and without `--yes` nothing changes). Steps that need
//! root are printed, never run. NixOS hosts use the `services.rig-box` module
//! instead. Design: `docs/superpowers/specs/2026-12-19-rig-box-design.md`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::core::version::RUNTIME_VERSION;
use crate::rigbox::step::{
    capture, capture_stdout, host_name, line, rig_binary, run_attached, user_name, Prompt, Setup,
    State, StepStatus,
};
use crate::rigbox::{addon, scoped_token, unit, userns};
use rig_core::acp_config;

pub struct SetupOpts {
    pub yes: bool,
    pub agents: Vec<String>,
    /// Add-ons to set up beside the runtime.
    pub with: Vec<String>,
    /// `KEY=VALUE` settings for them.
    pub set: Vec<String>,
}

// ---- sandbox -------------------------------------------------------------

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

fn step_sandbox(setup: &Setup) -> State {
    let out = setup.out;
    setup.header("sandbox: bubblewrap and unprivileged user namespaces");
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

// ---- runtime service -----------------------------------------------------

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
                "lingering is off: the runtime stops when you log out. Enable it (as root):",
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

fn step_runtime(setup: &Setup) -> State {
    let (out, prompt) = (setup.out, setup.prompt);
    setup.header("runtime: systemd user service");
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
                "moved the administrative token to {}; add-ons get a scoped token",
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

// ---- [acp] agents --------------------------------------------------------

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

fn step_agents(setup: &Setup, wanted: &[String]) -> State {
    let (out, prompt) = (setup.out, setup.prompt);
    setup.header("agents that editors are offered");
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

// ---- commands -----------------------------------------------------------------

pub fn setup(out: &Output, opts: &SetupOpts) -> i32 {
    let selected = addon::select(&opts.with)
        .and_then(|addons| Ok((addon::settings(&addons, &opts.set)?, addons)));
    let (settings, addons) = match selected {
        Ok(selected) => selected,
        Err(err) => {
            out.error(&err);
            return 2;
        }
    };
    let prompt = Prompt::new(opts.yes);
    out.human(&format!(
        "rig box setup: this host as a rig runner (rig {}, runtime {})",
        crate::core::version::BUILD_INFO.version,
        RUNTIME_VERSION
    ));
    for addon in &addons {
        let why = if opts.with.iter().any(|name| name == addon.name()) {
            "with"
        } else {
            "already set up here, so with"
        };
        out.human(&format!("{why} {}", addon.name()));
    }
    let steps = 3 + addons.iter().map(|addon| addon.steps()).sum::<usize>();
    let setup = Setup::new(out, &prompt, steps);
    let mut states = vec![step_sandbox(&setup)];
    let runtime = step_runtime(&setup);
    states.push(runtime);
    states.push(step_agents(&setup, &opts.agents));
    for addon in &addons {
        states.extend(addon.setup(&setup, &settings, runtime));
    }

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

/// `rig box token`: make sure an add-on's token is one the runtime accepts,
/// minting and writing it when not. The NixOS modules run it as a oneshot
/// between the runtime and the add-on's service; setup does the same in the
/// add-on's steps. Never prints the token.
pub fn token(out: &Output, opts: &TokenOpts) -> i32 {
    let paths = Paths::from_env();
    let mut target = scoped_token::Target {
        url: unit::runtime_url(unit::port()),
        admin_token_file: unit::admin_token_path(&paths),
        token_file: unit::token_path(&paths),
        holder: "the add-on".into(),
        label: format!("box on {}", host_name()),
    };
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
    match scoped_token::ensure(&target, wait) {
        Ok(outcome) => {
            if out.json {
                out.print_json(&outcome);
            } else if outcome.changed() {
                out.human(&format!(
                    "minted token {} into {} ({})",
                    outcome.id.as_deref().unwrap_or(""),
                    target.token_file.display(),
                    outcome.reason.as_deref().unwrap_or("")
                ));
                if let Some(replaced) = scoped_token::describe_replaced(&outcome) {
                    out.human(&replaced);
                }
            } else {
                out.human(&format!(
                    "the token in {} is valid; kept",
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

pub fn status(out: &Output, with: &[String]) -> i32 {
    let addons = match addon::select(with) {
        Ok(addons) => addons,
        Err(err) => {
            out.error(&err);
            return 2;
        }
    };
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

    for addon in addons {
        rows.extend(addon.status());
    }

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

//! `rig box setup` / `rig box status` against a stubbed host: a private HOME,
//! and `PATH` holding only stub `systemctl`, `loginctl`, `bwrap` and `t3`
//! scripts that record their arguments. Nothing reaches the real systemd, T3
//! install or settings: with `PATH` limited to the stubs, a step that called a
//! program the test did not stub would fail instead of touching the host.
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

struct Host {
    base: PathBuf,
    stubs: PathBuf,
    state: PathBuf,
}

const SYSTEMCTL: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_STATE/systemctl.log"
case "$2" in
  show-environment) exit 0 ;;
  daemon-reload) exit 0 ;;
  enable) : > "$STUB_STATE/enabled"; exit 0 ;;
  start|restart) : > "$STUB_STATE/active"; exit 0 ;;
  is-enabled) if [ -e "$STUB_STATE/enabled" ]; then echo enabled; exit 0; fi; echo disabled; exit 1 ;;
  is-active) if [ -e "$STUB_STATE/active" ]; then echo active; exit 0; fi; echo inactive; exit 3 ;;
esac
exit 1
"#;

/// The T3 build `rig box setup` pins.
const NIGHTLY: &str = "0.1.17-nightly.20261219.6451";

const LOGINCTL: &str = "#!/bin/sh\necho no\n";

const BWRAP: &str = "#!/bin/sh\nexit 0\n";

const T3: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_STATE/t3.log"
case "$1" in
  --version) echo "t3 v$STUB_T3_VERSION"; exit 0 ;;
  status)
    if [ -e "$STUB_STATE/t3-up" ]; then
      echo '{"service": {"supported": true, "installed": true}}'
    else
      echo '{"service": {"supported": true, "installed": false}}'
    fi
    exit 0 ;;
  up) : > "$STUB_STATE/t3-up"; exit 0 ;;
  connect) exit 0 ;;
  service) exit 0 ;;
esac
exit 1
"#;

impl Host {
    fn new(tag: &str) -> Self {
        let base = common::temp_dir(tag);
        let stubs = base.join("stubs");
        let state = base.join("state");
        std::fs::create_dir_all(&stubs).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(base.join("home")).unwrap();
        for (name, body) in [
            ("systemctl", SYSTEMCTL),
            ("loginctl", LOGINCTL),
            ("bwrap", BWRAP),
            ("t3", T3),
        ] {
            let path = stubs.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self { base, stubs, state }
    }

    fn rig(&self, t3_version: &str) -> assert_cmd::Command {
        let mut cmd = common::rig_in(&self.base);
        cmd.env("PATH", &self.stubs)
            .env("STUB_STATE", &self.state)
            .env("STUB_T3_VERSION", t3_version)
            .env("USER", "boxuser")
            .env("T3CODE_HOME", self.t3_home())
            .env_remove("T3CODE_INSTALL_BIN_DIR")
            .env_remove("RIG_BWRAP")
            .env_remove("KIT_BWRAP")
            .env_remove("NP_LOCATION");
        cmd
    }

    fn t3_home(&self) -> PathBuf {
        self.base.join("t3home")
    }

    fn settings(&self) -> PathBuf {
        self.t3_home().join("userdata/settings.json")
    }

    fn unit(&self) -> PathBuf {
        self.base
            .join("home/.config/systemd/user/rig-runtime.service")
    }

    fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.state.join(name)).unwrap_or_default()
    }

    fn user_config(&self) -> String {
        std::fs::read_to_string(common::user_config_path(&self.base)).unwrap()
    }
}

fn stdout(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

fn rig_bin() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_rig")).canonicalize().unwrap()
}

#[test]
fn setup_with_yes_does_every_step_once() {
    let host = Host::new("box-setup");
    let assert = host
        .rig(NIGHTLY)
        .args([
            "box",
            "setup",
            "--yes",
            "--agents",
            "wito-opencode,claude-code",
            "--hostname",
            "t3.box.example.com",
        ])
        .assert()
        .success();
    let out = stdout(&assert);

    let unit = std::fs::read_to_string(host.unit()).expect("unit written");
    let token_file = host.base.join("config/box-runtime-token");
    assert!(
        unit.contains("Environment=\"RIG_RUNTIME_PLAIN=1\""),
        "{unit}"
    );
    assert!(
        unit.contains("Environment=\"RIG_RUNTIME_PORT=7443\""),
        "{unit}"
    );
    assert!(
        unit.contains(&format!(
            "runtime start --foreground\" \"{}\" \"{}\"",
            token_file.display(),
            rig_bin().display()
        )),
        "{unit}"
    );
    let token = std::fs::read_to_string(&token_file).expect("token written");
    assert_eq!(token.len(), 64, "{token:?}");
    assert!(!unit.contains(&token), "the token stays out of the unit");
    let service_env = std::fs::read_to_string(host.t3_home().join("service.env")).unwrap();
    assert_eq!(
        service_env,
        format!("RIG_RUNTIME_URL=http://127.0.0.1:7443\nRIG_RUNTIME_TOKEN={token}\n")
    );
    assert!(
        out.contains("export RIG_RUNTIME_URL=http://127.0.0.1:7443"),
        "{out}"
    );
    let systemctl = host.log("systemctl.log");
    for call in [
        "--user daemon-reload",
        "--user enable rig-runtime.service",
        "--user start rig-runtime.service",
    ] {
        assert!(systemctl.contains(call), "missing {call}: {systemctl}");
    }
    assert!(out.contains("sudo loginctl enable-linger boxuser"), "{out}");

    assert!(
        host.log("t3.log")
            .contains("up --yes --no-connect --no-lan"),
        "{}",
        host.log("t3.log")
    );
    assert!(!host.log("t3.log").contains("connect --for"));
    assert!(out.contains("browser setup"), "{out}");

    let config = host.user_config();
    assert!(config.contains("[analytics]"), "kept: {config}");
    assert!(
        config.contains(r#"agents = ["wito-opencode", "claude-code"]"#),
        "{config}"
    );

    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(host.settings()).unwrap()).unwrap();
    let rig = &settings["providerInstances"]["rig"];
    assert_eq!(rig["driver"], "acpRegistry");
    assert_eq!(rig["displayName"], "Rig");
    assert_eq!(rig["config"]["source"], "local");
    assert_eq!(
        rig["config"]["commandPath"],
        rig_bin().to_string_lossy().as_ref()
    );
    assert_eq!(rig["config"]["commandArgs"], serde_json::json!(["acp"]));

    assert!(out.contains("reverse_proxy 127.0.0.1:3773"), "{out}");
    assert!(out.contains("boxuser@"), "{out}");
    assert!(out.contains("box ready"), "{out}");

    // A second run finds everything done and changes nothing.
    let settings_before = std::fs::read_to_string(host.settings()).unwrap();
    let systemctl_before = host.log("systemctl.log");
    let assert = host
        .rig(NIGHTLY)
        .args([
            "box",
            "setup",
            "--yes",
            "--agents",
            "wito-opencode,claude-code",
        ])
        .assert()
        .success();
    let again = stdout(&assert);
    assert!(again.contains("box ready"), "{again}");
    assert_eq!(
        std::fs::read_to_string(host.settings()).unwrap(),
        settings_before
    );
    let new_calls = &host.log("systemctl.log")[systemctl_before.len()..];
    for verb in ["daemon-reload", "enable", "start", "restart"] {
        assert!(
            !new_calls.lines().any(|l| l.split(' ').nth(1) == Some(verb)),
            "second run called systemctl {verb}: {new_calls}"
        );
    }
    assert_eq!(host.log("t3.log").matches("up --yes").count(), 1);
    assert!(!host.log("t3.log").contains("service restart"));
    assert_eq!(
        std::fs::read_to_string(&token_file).unwrap(),
        token,
        "the token is generated once"
    );

    let assert = host
        .rig(NIGHTLY)
        .args(["--json", "box", "status"])
        .assert()
        .success();
    let rows: serde_json::Value = serde_json::from_str(&stdout(&assert)).unwrap();
    for row in rows.as_array().unwrap() {
        let state = row["state"].as_str().unwrap();
        assert!(state == "ok" || state == "manual", "{row}");
    }
}

#[test]
fn an_untested_t3_gets_the_wizard_rows_and_an_untouched_settings_file() {
    let host = Host::new("box-untested-t3");
    let assert = host
        .rig("0.3.0")
        .args(["box", "setup", "--yes"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("not a version rig was tested with"), "{out}");
    assert!(out.contains("Local ACP command"), "{out}");
    assert!(
        out.contains(&format!("Executable: {}", rig_bin().display())),
        "{out}"
    );
    assert!(out.contains("Argument 1: acp"), "{out}");
    assert!(!host.settings().exists());
}

#[test]
fn a_malformed_settings_file_is_left_alone() {
    let host = Host::new("box-malformed");
    std::fs::create_dir_all(host.settings().parent().unwrap()).unwrap();
    std::fs::write(host.settings(), "{ not json").unwrap();
    let assert = host
        .rig(NIGHTLY)
        .args(["box", "setup", "--yes"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("not valid JSON"), "{out}");
    assert!(out.contains("Argument 1: acp"), "{out}");
    assert_eq!(
        std::fs::read_to_string(host.settings()).unwrap(),
        "{ not json"
    );
}

#[test]
fn without_yes_or_a_terminal_nothing_changes() {
    let host = Host::new("box-no-yes");
    let assert = host
        .rig(NIGHTLY)
        .args([
            "box",
            "setup",
            "--agents",
            "a",
            "--connect-for",
            "me@example.com",
        ])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(
        out.contains("skipped (no terminal; rerun with --yes)"),
        "{out}"
    );
    assert!(!host.unit().exists());
    assert!(!host.settings().exists());
    assert!(!host.base.join("config/box-runtime-token").exists());
    assert!(!host.t3_home().join("service.env").exists());
    assert!(!host.user_config().contains("[acp]"));
    let t3 = host.log("t3.log");
    assert!(!t3.contains("up "), "{t3}");
    assert!(!t3.contains("connect"), "{t3}");
    let systemctl = host.log("systemctl.log");
    assert!(
        systemctl.lines().all(|l| matches!(
            l.split(' ').nth(1),
            Some("show-environment" | "is-enabled" | "is-active")
        )),
        "{systemctl}"
    );
}

#[test]
fn connect_for_runs_t3_connect_when_confirmed() {
    let host = Host::new("box-connect");
    host.rig(NIGHTLY)
        .args(["box", "setup", "--yes", "--connect-for", "me@example.com"])
        .assert()
        .success();
    assert!(host.log("t3.log").contains("connect --for me@example.com"));
}

#[test]
fn a_missing_bwrap_blocks_setup_with_a_fix() {
    let host = Host::new("box-no-bwrap");
    std::fs::remove_file(host.stubs.join("bwrap")).unwrap();
    let assert = host
        .rig(NIGHTLY)
        .args(["box", "setup", "--yes"])
        .assert()
        .failure()
        .code(1);
    let out = stdout(&assert);
    assert!(out.contains("bwrap is not installed"), "{out}");
    assert!(out.contains("apt-get install bubblewrap"), "{out}");
}

#[test]
fn an_installed_t3_service_is_restarted_onto_the_box_runtime() {
    let host = Host::new("box-t3-installed");
    std::fs::write(host.state.join("t3-up"), "").unwrap();
    std::fs::create_dir_all(host.t3_home()).unwrap();
    std::fs::write(
        host.t3_home().join("service.env"),
        "# mine\nT3CODE_LAN=false\n",
    )
    .unwrap();
    host.rig(NIGHTLY)
        .args(["box", "setup", "--yes"])
        .assert()
        .success();
    let t3 = host.log("t3.log");
    assert!(t3.contains("service restart"), "{t3}");
    assert!(!t3.contains("up --yes"), "{t3}");
    let env = std::fs::read_to_string(host.t3_home().join("service.env")).unwrap();
    assert!(
        env.starts_with("# mine\nT3CODE_LAN=false\nRIG_RUNTIME_URL="),
        "{env}"
    );
    let mode = std::fs::metadata(host.t3_home().join("service.env"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_stable_release_of_the_tested_line_is_seeded_too() {
    let host = Host::new("box-stable-t3");
    host.rig("0.1.17")
        .args(["box", "setup", "--yes"])
        .assert()
        .success();
    assert!(host.settings().exists());
}

#[test]
fn an_unknown_prerelease_suffix_is_not_seeded() {
    let host = Host::new("box-rc-t3");
    let assert = host
        .rig("0.1.17-rc.1")
        .args(["box", "setup", "--yes"])
        .assert()
        .success();
    assert!(stdout(&assert).contains("Argument 1: acp"));
    assert!(!host.settings().exists());
}

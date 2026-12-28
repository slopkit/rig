//! `rig box setup` / `rig box status`, alone and with the `t3-env` add-on
//! (`layers/t3-env/box/`), against a stubbed host: a private HOME,
//! and `PATH` holding only stub `systemctl`, `loginctl`, `bwrap` and `t3`
//! scripts that record their arguments. Nothing reaches the real systemd, T3
//! install or settings: with `PATH` limited to the stubs, a step that called a
//! program the test did not stub would fail instead of touching the host.
//!
//! The runtime is an in-process stub of `/healthz` and `/v1/tokens` on a free
//! port (`RIG_RUNTIME_PORT`): it mints `rigjwt1.stub.<n>` tokens for the
//! administrative token in the box's `box-admin-token`, answers a JWT's own
//! listing, and records what each mint asked for.
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

struct Host {
    base: PathBuf,
    stubs: PathBuf,
    state: PathBuf,
    runtime: Runtime,
    _tokio: tokio::runtime::Runtime,
}

#[derive(Clone)]
struct Runtime {
    port: u16,
    admin_file: PathBuf,
    inner: Arc<Mutex<Minted>>,
}

#[derive(Default)]
struct Minted {
    /// `(token, id, scopes, revoked)`.
    tokens: Vec<(String, String, Value, bool)>,
    /// Every mint body, `replaces` swapped for the id of the token it named.
    requests: Vec<Value>,
}

fn bearer(headers: &HeaderMap) -> String {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_string()
}

async fn healthz() -> Response {
    Json(json!({ "ok": true, "service": "rig-runtime", "version": "stub" })).into_response()
}

async fn list(State(rt): State<Runtime>, headers: HeaderMap) -> Response {
    let presented = bearer(&headers);
    let inner = rt.inner.lock().unwrap();
    match inner
        .tokens
        .iter()
        .find(|(token, _, _, revoked)| *token == presented && !revoked)
    {
        Some((_, id, scopes, _)) => Json(json!({ "tokens": [{
            "id": id, "kind": "jwt", "label": "t3", "scopes": scopes,
            "createdAt": 1, "expiresAt": 0, "secrets": [], "revoked": false,
        }] }))
        .into_response(),
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}

async fn mint(State(rt): State<Runtime>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let admin = std::fs::read_to_string(&rt.admin_file).unwrap_or_default();
    if admin.trim().is_empty() || bearer(&headers) != admin.trim() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut inner = rt.inner.lock().unwrap();
    let n = inner.tokens.len() + 1;
    let (token, id) = (format!("rigjwt1.stub.{n}"), format!("t{n}"));
    let mut answer = json!({ "id": id, "kind": "jwt", "token": token });
    let mut seen = body.clone();
    if let Some(old) = body["replaces"].as_str() {
        if let Some(entry) = inner.tokens.iter_mut().find(|entry| entry.0 == old) {
            entry.3 = true;
            answer["replaced"] = json!({ "id": entry.1, "sessions": 2 });
            seen["replaces"] = json!(entry.1);
        }
    }
    inner.requests.push(seen);
    inner
        .tokens
        .push((token, id, body["scopes"].clone(), false));
    (StatusCode::CREATED, Json(answer)).into_response()
}

impl Runtime {
    fn start(admin_file: PathBuf) -> (Self, tokio::runtime::Runtime) {
        let tokio = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = tokio
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let runtime = Runtime {
            port,
            admin_file,
            inner: Arc::default(),
        };
        let app = Router::new()
            .route("/healthz", get(healthz))
            .route("/v1/tokens", get(list).post(mint))
            .with_state(runtime.clone());
        tokio.spawn(async move { axum::serve(listener, app).await.unwrap() });
        (runtime, tokio)
    }

    fn requests(&self) -> Vec<Value> {
        self.inner.lock().unwrap().requests.clone()
    }

    fn revoke_all(&self) {
        for entry in self.inner.lock().unwrap().tokens.iter_mut() {
            entry.3 = true;
        }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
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
        let (runtime, tokio) = Runtime::start(base.join("config/box-admin-token"));
        Self {
            base,
            stubs,
            state,
            runtime,
            _tokio: tokio,
        }
    }

    fn rig(&self, t3_version: &str) -> assert_cmd::Command {
        let mut cmd = common::rig_in(&self.base);
        cmd.env("PATH", &self.stubs)
            .env("STUB_STATE", &self.state)
            .env("STUB_T3_VERSION", t3_version)
            .env("USER", "boxuser")
            .env("RIG_RUNTIME_PORT", self.runtime.port.to_string())
            .env("RIG_BOX_RUNTIME_WAIT_SECS", "5")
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

    fn admin_token_file(&self) -> PathBuf {
        self.base.join("config/box-admin-token")
    }

    fn t3_token_file(&self) -> PathBuf {
        self.base.join("config/box-runtime-token")
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn user_config(&self) -> String {
        std::fs::read_to_string(common::user_config_path(&self.base)).unwrap()
    }
}

fn stdout(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|name| name.trim().to_string())
        .unwrap_or_default()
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
            "--with",
            "t3-env",
            "--set",
            "hostname=t3.box.example.com",
        ])
        .assert()
        .success();
    let out = stdout(&assert);

    let unit = std::fs::read_to_string(host.unit()).expect("unit written");
    let admin_file = host.admin_token_file();
    let url = host.runtime.url();
    assert!(
        unit.contains("Environment=\"RIG_RUNTIME_PLAIN=1\""),
        "{unit}"
    );
    assert!(
        unit.contains(&format!(
            "Environment=\"RIG_RUNTIME_PORT={}\"",
            host.runtime.port
        )),
        "{unit}"
    );
    // The runtime runs with the administrative token; T3 never sees it.
    assert!(
        unit.contains(&format!(
            "runtime start --foreground\" \"{}\" \"{}\"",
            admin_file.display(),
            rig_bin().display()
        )),
        "{unit}"
    );
    let admin = std::fs::read_to_string(&admin_file).expect("admin token written");
    assert_eq!(admin.len(), 64, "{admin:?}");
    assert!(!unit.contains(&admin), "the token stays out of the unit");
    let mode = std::fs::metadata(&admin_file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let token = Host::read(&host.t3_token_file());
    assert_eq!(token, "rigjwt1.stub.1", "T3 holds the minted JWT");
    let mode = std::fs::metadata(host.t3_token_file())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(
        host.runtime.requests(),
        vec![
            json!({ "label": format!("t3 on {}", host_name()), "scopes": ["acp", "session:create", "upload"] })
        ]
    );
    let service_env = std::fs::read_to_string(host.t3_home().join("service.env")).unwrap();
    assert_eq!(
        service_env,
        format!("RIG_RUNTIME_URL={url}\nRIG_RUNTIME_TOKEN={token}\n")
    );
    assert!(!service_env.contains(&admin));
    assert!(
        out.contains(&format!("export RIG_RUNTIME_URL={url}")),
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
        Host::read(&admin_file),
        admin,
        "the token is generated once"
    );
    assert_eq!(
        Host::read(&host.t3_token_file()),
        token,
        "a valid token is kept"
    );
    assert_eq!(host.runtime.requests().len(), 1, "no second mint");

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
        .args(["box", "setup", "--yes", "--with", "t3-env"])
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
        .args(["box", "setup", "--yes", "--with", "t3-env"])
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
            "--with",
            "t3-env",
            "--set",
            "connect-for=me@example.com",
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
    assert!(!host.admin_token_file().exists());
    assert!(!host.t3_token_file().exists());
    assert!(host.runtime.requests().is_empty());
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
        .args([
            "box",
            "setup",
            "--yes",
            "--with",
            "t3-env",
            "--set",
            "connect-for=me@example.com",
        ])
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
        .args(["box", "setup", "--yes", "--with", "t3-env"])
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
        .args(["box", "setup", "--yes", "--with", "t3-env"])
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
        .args(["box", "setup", "--yes", "--with", "t3-env"])
        .assert()
        .success();
    assert!(host.settings().exists());
}

#[test]
fn an_unknown_prerelease_suffix_is_not_seeded() {
    let host = Host::new("box-rc-t3");
    let assert = host
        .rig("0.1.17-rc.1")
        .args(["box", "setup", "--yes", "--with", "t3-env"])
        .assert()
        .success();
    assert!(stdout(&assert).contains("Argument 1: acp"));
    assert!(!host.settings().exists());
}

#[test]
fn a_revoked_t3_token_is_replaced_and_t3_restarted() {
    let host = Host::new("box-revoked");
    host.rig(NIGHTLY)
        .args(["box", "setup", "--yes", "--with", "t3-env"])
        .assert()
        .success();
    assert_eq!(Host::read(&host.t3_token_file()), "rigjwt1.stub.1");
    host.runtime.revoke_all();

    let assert = host
        .rig(NIGHTLY)
        .args(["--json", "box", "status"])
        .assert()
        .success();
    let rows: Value = serde_json::from_str(&stdout(&assert)).unwrap();
    let t3 = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["step"] == "t3")
        .unwrap();
    assert_eq!(t3["state"], "todo", "{t3}");
    assert!(
        t3["detail"]
            .as_str()
            .unwrap()
            .contains("T3 token needs minting"),
        "{t3}"
    );

    let assert = host
        .rig(NIGHTLY)
        .args(["box", "setup", "--yes"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("the runtime refuses T3's token"), "{out}");
    assert!(
        out.contains("it replaces token t1 and owns its 2 session(s)"),
        "{out}"
    );
    assert_eq!(Host::read(&host.t3_token_file()), "rigjwt1.stub.2");
    assert_eq!(host.runtime.requests()[1]["replaces"], "t1");
    let env = Host::read(&host.t3_home().join("service.env"));
    assert!(env.contains("RIG_RUNTIME_TOKEN=rigjwt1.stub.2\n"), "{env}");
    // T3's service was installed by the first run; it restarts onto the token.
    assert!(host.log("t3.log").contains("service restart"));
}

#[test]
fn a_box_from_before_the_split_keeps_its_admin_token_and_gives_t3_a_jwt() {
    let host = Host::new("box-legacy");
    let legacy = "cd".repeat(32);
    std::fs::create_dir_all(host.base.join("config")).unwrap();
    std::fs::write(host.t3_token_file(), &legacy).unwrap();
    std::fs::create_dir_all(host.t3_home()).unwrap();
    std::fs::write(
        host.t3_home().join("service.env"),
        format!(
            "RIG_RUNTIME_URL={}\nRIG_RUNTIME_TOKEN={legacy}\n",
            host.runtime.url()
        ),
    )
    .unwrap();
    let assert = host
        .rig(NIGHTLY)
        .args(["box", "setup", "--yes", "--with", "t3-env"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("moved the administrative token"), "{out}");
    assert!(out.contains("T3 held the administrative token"), "{out}");
    assert_eq!(Host::read(&host.admin_token_file()), legacy);
    assert_eq!(Host::read(&host.t3_token_file()), "rigjwt1.stub.1");
    // The administrative token is not a JWT: nothing to replace.
    assert!(host.runtime.requests()[0].get("replaces").is_none());
    let env = Host::read(&host.t3_home().join("service.env"));
    assert!(!env.contains(&legacy), "{env}");
}

#[test]
fn box_token_mints_once_then_keeps() {
    let host = Host::new("box-token");
    let admin = "ef".repeat(32);
    std::fs::create_dir_all(host.base.join("config")).unwrap();
    std::fs::write(host.admin_token_file(), &admin).unwrap();
    let token_file = host.base.join("elsewhere/t3-token");
    let run = || {
        let assert = host
            .rig(NIGHTLY)
            .args([
                "--json",
                "box",
                "token",
                "--url",
                &host.runtime.url(),
                "--token-file",
                token_file.to_str().unwrap(),
                "--label",
                "t3 on vm",
                "--wait",
                "5",
            ])
            .assert()
            .success();
        serde_json::from_str::<Value>(&stdout(&assert)).unwrap()
    };
    let first = run();
    assert_eq!(first["state"], "minted", "{first}");
    assert_eq!(first["id"], "t1");
    let written = Host::read(&token_file);
    assert_eq!(written, "rigjwt1.stub.1");
    assert!(
        !first.to_string().contains(&written),
        "the token is not printed"
    );
    assert_eq!(host.runtime.requests()[0]["label"], "t3 on vm");
    assert_eq!(run()["state"], "kept");
    host.runtime.revoke_all();
    let third = run();
    assert_eq!(third["state"], "minted");
    assert_eq!(third["replaced"], json!({ "id": "t1", "sessions": 2 }));
    assert_eq!(Host::read(&token_file), "rigjwt1.stub.2");

    // Without its administrative token there is nothing to mint with.
    std::fs::remove_file(host.admin_token_file()).unwrap();
    host.rig(NIGHTLY)
        .args(["box", "token", "--url", &host.runtime.url(), "--wait", "1"])
        .assert()
        .failure();
}

/// Without an add-on a box is a runtime: nothing of T3 is looked at or written.
#[test]
fn setup_alone_sets_up_the_runtime_only() {
    let host = Host::new("box-alone");
    let assert = host
        .rig(NIGHTLY)
        .args(["box", "setup", "--yes", "--agents", "a"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("[3/3]"), "{out}");
    assert!(!out.contains("T3"), "{out}");
    assert!(host.unit().exists());
    assert!(host.admin_token_file().exists());
    assert_eq!(host.log("t3.log"), "");
    assert!(!host.t3_home().exists());
    assert!(!host.t3_token_file().exists());
    assert!(host.runtime.requests().is_empty());

    let status = |args: &[&str]| -> Vec<String> {
        let assert = host.rig(NIGHTLY).args(args).assert().success();
        let rows: Value = serde_json::from_str(&stdout(&assert)).unwrap();
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["step"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        status(&["--json", "box", "status"]),
        ["sandbox", "runtime", "agents"]
    );
    assert_eq!(
        status(&["--json", "box", "status", "--with", "t3-env"]),
        ["sandbox", "runtime", "agents", "t3", "browser", "provider", "routes"]
    );
}

#[test]
fn an_unknown_add_on_or_setting_changes_nothing() {
    let host = Host::new("box-unknown");
    for (args, needle) in [
        (vec!["--with", "zed"], "no box add-on 'zed'"),
        (vec!["--set", "hostname=x"], "name it with --with"),
        (
            vec!["--with", "t3-env", "--set", "host=x"],
            "--set host: no such setting",
        ),
        (
            vec!["--with", "t3-env", "--set", "hostname"],
            "expected KEY=VALUE",
        ),
    ] {
        let assert = host
            .rig(NIGHTLY)
            .args(["box", "setup", "--yes"])
            .args(&args)
            .assert()
            .code(2);
        let err = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
        assert!(err.contains(needle), "{args:?}: {err}");
    }
    assert!(!host.unit().exists());
}

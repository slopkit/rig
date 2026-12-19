//! `rig token …` against an in-process stub of the runtime's `/v1/tokens`.
//!
//! The stub records what the CLI sent, so the test checks the wire (a secret
//! value travels in the PUT body and nowhere else) as well as the output.

use std::sync::{Arc, Mutex};

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use serde_json::{json, Value};

mod common;

const TOKEN: &str = "stub-secret";

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<Value>>>);

fn view() -> Value {
    json!({
        "id": "j1", "kind": "jwt", "label": "acme", "scopes": ["session:create"],
        "createdAt": 1, "expiresAt": 0, "agents": ["reviewer"],
        "secrets": ["GITLAB_TOKEN"], "revoked": false,
    })
}

async fn list() -> Response {
    Json(json!({ "tokens": [view()] })).into_response()
}

async fn mint(State(seen): State<Seen>, Json(body): Json<Value>) -> Response {
    seen.0.lock().unwrap().push(json!({ "mint": body }));
    let mut minted = view();
    minted["token"] = json!("rigjwt1.abcd.SECRET");
    (StatusCode::CREATED, Json(minted)).into_response()
}

async fn show(AxumPath(id): AxumPath<String>) -> Response {
    if id == "j1" {
        Json(view()).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no token nope" })),
        )
            .into_response()
    }
}

async fn revoke(
    State(seen): State<Seen>,
    AxumPath(id): AxumPath<String>,
    headers: axum::http::HeaderMap,
) -> Response {
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    seen.0
        .lock()
        .unwrap()
        .push(json!({ "revoke": id, "bearer": bearer }));
    Json(json!({ "revoked": ["j1", "j2"], "sessions": ["s1"] })).into_response()
}

async fn set_secret(
    State(seen): State<Seen>,
    AxumPath((id, name)): AxumPath<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    seen.0
        .lock()
        .unwrap()
        .push(json!({ "set": [id, name], "body": body }));
    StatusCode::NO_CONTENT.into_response()
}

async fn unset_secret() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

fn start_stub(seen: Seen) -> (String, tokio::runtime::Runtime) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let app = Router::new()
        .route("/v1/tokens", get(list).post(mint))
        .route("/v1/tokens/{id}", get(show).delete(revoke))
        .route(
            "/v1/tokens/{id}/secrets/{name}",
            put(set_secret).delete(unset_secret),
        )
        .with_state(seen);
    let addr = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stub");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve stub") });
        addr
    });
    (format!("http://{addr}"), runtime)
}

fn rig(dir: &std::path::Path) -> assert_cmd::Command {
    let mut cmd = common::rig_in(dir);
    cmd.env("RIG_RUNTIME_TOKEN", TOKEN);
    cmd
}

fn stdout(assert: assert_cmd::assert::Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

#[test]
fn token_commands_round_trip_against_a_stub_runtime() {
    let seen = Seen::default();
    let (url, _runtime) = start_stub(seen.clone());
    let dir = common::temp_dir("stub-token");

    let minted = stdout(
        rig(&dir)
            .args([
                "token",
                "mint",
                "--label",
                "acme",
                "--scope",
                "session:create",
                "--agent",
                "reviewer",
                "--ttl",
                "30d",
                "--runtime",
                &url,
            ])
            .assert()
            .success(),
    );
    assert!(minted.contains("rigjwt1.abcd.SECRET"), "{minted}");
    let sent = seen.0.lock().unwrap()[0]["mint"].clone();
    assert_eq!(sent["scopes"], json!(["session:create"]));
    assert_eq!(sent["agents"], json!(["reviewer"]));
    assert_eq!(sent["ttlMs"], json!(2_592_000_000_i64));

    let listed = stdout(
        rig(&dir)
            .args(["token", "list", "--runtime", &url])
            .assert()
            .success(),
    );
    assert!(
        listed.contains("j1  jwt  acme  session:create  secrets=GITLAB_TOKEN"),
        "{listed}"
    );

    let shown = stdout(
        rig(&dir)
            .args(["token", "show", "j1", "--runtime", &url])
            .assert()
            .success(),
    );
    assert!(shown.contains("agents   reviewer"), "{shown}");
    let missing = rig(&dir)
        .args(["token", "show", "nope", "--runtime", &url])
        .assert()
        .failure();
    let stderr = String::from_utf8(missing.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("no token nope"), "{stderr}");

    // The value comes from stdin, travels in the body, and is never printed.
    let set = rig(&dir)
        .args([
            "token",
            "secrets",
            "set",
            "j1",
            "GITLAB_TOKEN",
            "--runtime",
            &url,
        ])
        .write_stdin("glpat-from-stdin\n")
        .assert()
        .success();
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&set.get_output().stdout),
        String::from_utf8_lossy(&set.get_output().stderr)
    );
    assert!(!output.contains("glpat-from-stdin"), "{output}");
    let recorded = seen.0.lock().unwrap()[1].clone();
    assert_eq!(recorded["set"], json!(["j1", "GITLAB_TOKEN"]));
    assert_eq!(recorded["body"]["value"], "glpat-from-stdin");

    let file = dir.join("auth.json");
    std::fs::write(&file, "{\"a\":1}\n").unwrap();
    rig(&dir)
        .args(["token", "secrets", "set", "j1", "CODEX_AUTH", "--from-file"])
        .arg(&file)
        .args(["--runtime", &url])
        .assert()
        .success();
    assert_eq!(seen.0.lock().unwrap()[2]["body"]["value"], "{\"a\":1}\n");

    rig(&dir)
        .args([
            "token",
            "secrets",
            "unset",
            "j1",
            "GITLAB_TOKEN",
            "--runtime",
            &url,
        ])
        .assert()
        .success();
    let revoked = stdout(
        rig(&dir)
            .args(["token", "revoke", "j1", "--runtime", &url])
            .assert()
            .success(),
    );
    assert!(revoked.contains("revoked j1, j2"), "{revoked}");
    assert!(
        revoked.contains("stopped and archived 1 session it created: s1"),
        "{revoked}"
    );
}

/// `rig runner rm` revokes the runner login it held, a JWT included: it
/// cannot read the JWT's `jti`, so it names the token by the hash prefix the
/// runtime also accepts for a token revoking itself.
#[test]
fn runner_rm_revokes_a_jwt_login_by_its_own_id() {
    use sha2::{Digest, Sha256};
    let seen = Seen::default();
    let (url, _runtime) = start_stub(seen.clone());
    let dir = common::temp_dir("stub-runner-rm");
    let login = "rigjwt1.abcd.LOGIN";
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(
        dir.join("config/runners.toml"),
        format!("[runners.box]\nurl = \"{url}\"\ntoken = \"{login}\"\n"),
    )
    .unwrap();
    let removed = common::rig_in(&dir)
        .args(["runner", "rm", "box"])
        .assert()
        .success();
    let stderr = common::stderr_of(&removed);
    assert!(
        stderr.contains("removed runner box and revoked its token"),
        "{stderr}"
    );
    let id: String = Sha256::digest(login.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let recorded = seen.0.lock().unwrap().last().cloned().unwrap();
    assert_eq!(recorded["revoke"], json!(id));
    assert_eq!(recorded["bearer"], json!(format!("Bearer {login}")));
}

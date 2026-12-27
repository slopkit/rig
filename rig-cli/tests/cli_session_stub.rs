//! Happy-path session commands driven against an in-process HTTP stub.
//!
//! This starts a real axum server on an ephemeral loopback port, points the
//! compiled `rig` binary at it with `--runtime`, and checks the human output.
//! The stub mirrors the runtime session API shapes (see `runtime/src`).

use std::time::Duration;

use axum::extract::{Path as AxumPath, Request};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

mod common;

const TOKEN: &str = "stub-secret";

fn session(id: &str, name: &str, agent: &str, backend: &str, status: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "agent": agent,
        "backend": backend,
        "status": status,
    })
}

async fn auth(req: Request, next: Next) -> Response {
    let expected = format!("Bearer {TOKEN}");
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(|value| value == expected)
        .unwrap_or(false);
    if !ok {
        return (StatusCode::UNAUTHORIZED, "missing bearer token").into_response();
    }
    next.run(req).await
}

async fn list_sessions() -> Response {
    Json(json!({
        "sessions": [session("s1", "one", "deepwriter", "nix", "idle")],
    }))
    .into_response()
}

async fn get_by_id(AxumPath(id): AxumPath<String>) -> Response {
    if id == "s1" {
        Json(session("s1", "one", "deepwriter", "nix", "idle")).into_response()
    } else {
        (StatusCode::NOT_FOUND, "no such id").into_response()
    }
}

async fn get_by_name(AxumPath(name): AxumPath<String>) -> Response {
    if name == "one" {
        Json(session("s1", "one", "deepwriter", "nix", "idle")).into_response()
    } else {
        (StatusCode::NOT_FOUND, "no such name").into_response()
    }
}

async fn create_session() -> Response {
    (
        StatusCode::CREATED,
        Json(session("s2", "two", "a:latest", "nix", "running")),
    )
        .into_response()
}

async fn record_create(
    axum::extract::State(captured): axum::extract::State<
        std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    >,
    Json(body): Json<Value>,
) -> Response {
    captured.lock().unwrap().push(body);
    (
        StatusCode::CREATED,
        Json(session("s2", "two", "a:latest", "nix", "running")),
    )
        .into_response()
}

async fn create_login_ticket() -> Response {
    Json(json!({ "token": "ticket" })).into_response()
}

fn stub_app() -> Router {
    Router::new()
        .route("/v1/sessions", get(list_sessions).post(create_session))
        .route("/v1/sessions/by-name/{name}", get(get_by_name))
        .route("/v1/sessions/{id}", get(get_by_id))
        .route("/v1/login-tickets", post(create_login_ticket))
        .layer(middleware::from_fn(auth))
}

/// Start the stub on `127.0.0.1:0`, returning the base URL, the runtime that
/// keeps it alive, and a shutdown signal.
fn start_stub() -> (
    String,
    tokio::runtime::Runtime,
    tokio::sync::oneshot::Sender<()>,
) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let (addr, shutdown) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stub");
        let addr = listener.local_addr().expect("local addr");
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            axum::serve(listener, stub_app())
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await
                .expect("serve stub");
        });
        (addr, tx)
    });
    (format!("http://{addr}"), runtime, shutdown)
}

#[test]
fn session_commands_round_trip_against_a_stub_runtime() {
    let (url, runtime, shutdown) = start_stub();
    let dir = common::temp_dir("stub-session");
    std::thread::sleep(Duration::from_millis(50));

    // `session list` prints the row.
    let list = common::rig_in(&dir)
        .env("RIG_RUNTIME_TOKEN", TOKEN)
        .env("RIG_ROOT", &dir)
        .args(["session", "list", "--runtime", &url])
        .assert()
        .success();
    let stdout = String::from_utf8(list.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("s1  one  deepwriter  nix  idle"),
        "list stdout: {stdout:?}"
    );

    // `session get one` falls back to by-name and prints the session JSON.
    let get = common::rig_in(&dir)
        .env("RIG_RUNTIME_TOKEN", TOKEN)
        .env("RIG_ROOT", &dir)
        .args(["session", "get", "one", "--runtime", &url])
        .assert()
        .success();
    let stdout = String::from_utf8(get.get_output().stdout.clone()).unwrap();
    let value: Value = serde_json::from_str(&stdout).expect("session JSON");
    assert_eq!(value["name"], "one", "get stdout: {stdout:?}");
    assert_eq!(value["id"], "s1");

    // `session create` prints the 5-line summary with the login link.
    let create = common::rig_in(&dir)
        .env("RIG_RUNTIME_TOKEN", TOKEN)
        .env("RIG_ROOT", &dir)
        .args([
            "session",
            "create",
            "--agent",
            "a:latest",
            "--runtime",
            &url,
        ])
        .assert()
        .success();
    let stdout = String::from_utf8(create.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("agent    a:latest"),
        "create stdout: {stdout:?}"
    );
    assert!(
        stdout.contains(&format!("{url}/sessions/two?login=ticket")),
        "create stdout: {stdout:?}"
    );
    assert_eq!(stdout.lines().count(), 5, "create stdout: {stdout:?}");

    let _ = shutdown.send(());
    drop(runtime);
}

#[test]
fn session_create_request_body_is_pinned_as_todays_json() {
    use std::sync::{Arc, Mutex};

    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let seen = captured.clone();
    let (addr, shutdown) = runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stub");
        let addr = listener.local_addr().expect("local addr");
        let app = Router::new()
            .route("/v1/sessions", post(record_create))
            .route("/v1/login-tickets", post(create_login_ticket))
            .with_state(seen)
            .layer(middleware::from_fn(auth));
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await
                .expect("serve stub");
        });
        (addr, tx)
    });
    let url = format!("http://{addr}");
    let dir = common::temp_dir("stub-session-body");
    std::thread::sleep(Duration::from_millis(50));

    common::rig_in(&dir)
        .env("RIG_RUNTIME_TOKEN", TOKEN)
        .env("RIG_ROOT", &dir)
        .args([
            "session",
            "create",
            "--agent",
            "a:latest",
            "--name",
            "demo",
            "--backend",
            "nix",
            "--prompt",
            "do it",
            "--workdir",
            "clone:https://gitlab.com/a/b.git#main",
            "--clone-depth",
            "1",
            "--pull",
            "always",
            "--runtime",
            &url,
        ])
        .assert()
        .success();

    let bodies = captured.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1, "one create request");
    assert_eq!(
        bodies[0],
        json!({
            "name": "demo",
            "image": "a:latest",
            "agent": "a:latest",
            "backend": "nix",
            "work": {"prompt": "do it"},
            "workdir": {
                "kind": "clone",
                "url": "https://gitlab.com/a/b.git",
                "ref": "main",
                "depth": 1
            },
            "pull": "always"
        }),
        "the CLI create request body changed"
    );

    let _ = shutdown.send(());
    drop(runtime);
}

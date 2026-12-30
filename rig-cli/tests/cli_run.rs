//! `rig run`, `rig session prompt` and `rig logs` against an in-process stub
//! runtime: create, reuse, resume, headless exit codes, and the `--json` shape.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

mod common;

const TOKEN: &str = "stub-secret";

#[derive(Default)]
struct Stub {
    sessions: Vec<Value>,
    creates: Vec<Value>,
    resumes: usize,
    prompts: Vec<String>,
}

type Shared = Arc<Mutex<Stub>>;

fn find(stub: &Stub, key: &str) -> Option<Value> {
    stub.sessions
        .iter()
        .find(|s| s["id"] == key || s["name"] == key)
        .cloned()
}

async fn by_id(State(stub): State<Shared>, AxumPath(id): AxumPath<String>) -> Response {
    let stub = stub.lock().unwrap();
    match stub.sessions.iter().find(|s| s["id"] == id.as_str()) {
        Some(session) => Json(session.clone()).into_response(),
        None => (StatusCode::NOT_FOUND, "no such id").into_response(),
    }
}

async fn by_name(State(stub): State<Shared>, AxumPath(name): AxumPath<String>) -> Response {
    let stub = stub.lock().unwrap();
    match stub.sessions.iter().find(|s| s["name"] == name.as_str()) {
        Some(session) => Json(session.clone()).into_response(),
        None => (StatusCode::NOT_FOUND, "no such name").into_response(),
    }
}

async fn create(State(stub): State<Shared>, Json(body): Json<Value>) -> Response {
    let mut stub = stub.lock().unwrap();
    let n = stub.sessions.len() + 1;
    let name = body["name"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| format!("deepwriter-{n}"));
    let session = json!({
        "id": format!("s{n}"),
        "name": name,
        "agent": body["agent"],
        "backend": "nix",
        "status": "idle",
    });
    stub.creates.push(body);
    stub.sessions.push(session.clone());
    (StatusCode::CREATED, Json(session)).into_response()
}

async fn resume(State(stub): State<Shared>, AxumPath(id): AxumPath<String>) -> Response {
    let mut stub = stub.lock().unwrap();
    stub.resumes += 1;
    let Some(session) = stub.sessions.iter_mut().find(|s| s["id"] == id.as_str()) else {
        return (StatusCode::NOT_FOUND, "no such id").into_response();
    };
    session["status"] = json!("idle");
    Json(session.clone()).into_response()
}

async fn prompt(
    State(stub): State<Shared>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let text = body["prompt"].as_str().unwrap_or_default().to_string();
    {
        let mut stub = stub.lock().unwrap();
        if find(&stub, &id).is_none() {
            return (StatusCode::NOT_FOUND, "no such session").into_response();
        }
        stub.prompts.push(text.clone());
    }
    let mut lines = vec![
        json!({"update": {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read notes.md"}}),
        json!({"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hello "}}}),
        json!({"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "there."}}}),
    ];
    lines.push(match text.as_str() {
        "fail" => json!({"error": {"message": "model provider refused"}}),
        "cancel" => json!({"result": {"stopReason": "cancelled"}}),
        _ => json!({"result": {"stopReason": "end_turn", "turnId": "t"}}),
    });
    let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
    ([("content-type", "application/x-ndjson")], body).into_response()
}

async fn logs_ws(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|mut socket: WebSocket| async move {
        let backlog = json!({"type": "backlog", "frames": [
            {"stream": "session", "kind": "user", "text": "hi", "at": "t"},
            {"stream": "session", "kind": "assistant", "text": "hello", "at": "t"},
            {"stream": "process", "channel": "stderr", "text": "booted", "at": "t"},
        ]});
        let _ = socket.send(Message::Text(backlog.to_string().into())).await;
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
}

async fn login_ticket() -> Response {
    Json(json!({ "token": "ticket" })).into_response()
}

fn start(stub: Shared) -> (String, tokio::runtime::Runtime) {
    let app = Router::new()
        .route("/v1/sessions", post(create))
        .route("/v1/sessions/by-name/{name}", get(by_name))
        .route("/v1/sessions/{id}", get(by_id))
        .route("/v1/sessions/{id}/resume", post(resume))
        .route("/v1/sessions/{id}/prompt", post(prompt))
        .route("/v1/sessions/{id}/logs/ws", get(logs_ws))
        .route("/v1/login-tickets", post(login_ticket))
        .with_state(stub);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let addr = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    });
    std::thread::sleep(Duration::from_millis(50));
    (format!("http://{addr}"), runtime)
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn rig(dir: &std::path::Path, url: &str, args: &[&str]) -> Run {
    let output = common::rig_in(dir)
        .env("RIG_RUNTIME_TOKEN", TOKEN)
        .args(args)
        .args(["--runtime", url])
        .output()
        .unwrap();
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[test]
fn run_creates_once_then_reuses_the_session() {
    let stub = Shared::default();
    let (url, _rt) = start(stub.clone());
    let dir = common::temp_dir("run-create");

    let first = rig(&dir, &url, &["run", "deepwriter:latest", "say", "hi"]);
    assert_eq!(first.code, 0, "stderr: {}", first.stderr);
    assert_eq!(first.stdout, "Hello there.\n");
    assert!(first.stderr.contains("⏺ Read notes.md"), "{}", first.stderr);

    let second = rig(&dir, &url, &["run", "deepwriter:latest", "again"]);
    assert_eq!(second.code, 0, "stderr: {}", second.stderr);

    let stub = stub.lock().unwrap();
    assert_eq!(stub.creates.len(), 1, "the second run reuses the session");
    let body = &stub.creates[0];
    assert_eq!(body["name"], "deepwriter");
    assert!(
        body.get("pull").is_none(),
        "no --pull leaves the choice to the runtime"
    );
    assert_eq!(body["agent"], "deepwriter:latest");
    assert!(
        body.get("image").is_none(),
        "the CLI sends no image: the runtime never read it"
    );
    // A local runtime binds cwd at the same path.
    let cwd = std::fs::canonicalize(&dir).unwrap();
    assert_eq!(body["workdir"]["kind"], "host");
    assert_eq!(
        std::fs::canonicalize(body["workdir"]["path"].as_str().unwrap()).unwrap(),
        cwd
    );
    assert_eq!(stub.prompts, ["say hi", "again"]);
}

#[test]
fn run_resumes_a_stopped_session_and_new_takes_a_fresh_name() {
    let stub = Shared::default();
    stub.lock().unwrap().sessions.push(json!({
        "id": "s1", "name": "deepwriter", "agent": "deepwriter:latest",
        "backend": "nix", "status": "stopped",
    }));
    let (url, _rt) = start(stub.clone());
    let dir = common::temp_dir("run-resume");

    let resumed = rig(&dir, &url, &["run", "deepwriter", "hi"]);
    assert_eq!(resumed.code, 0, "stderr: {}", resumed.stderr);
    assert!(resumed.stderr.contains("resuming deepwriter"));

    let fresh = rig(
        &dir,
        &url,
        &["run", "deepwriter:latest", "--new", "--pull", "never", "hi"],
    );
    assert_eq!(fresh.code, 0, "stderr: {}", fresh.stderr);

    let stub = stub.lock().unwrap();
    assert_eq!(stub.resumes, 1);
    assert_eq!(stub.creates.len(), 1);
    assert!(
        stub.creates[0].get("name").is_none(),
        "--new leaves the name to the runtime"
    );
    assert_eq!(
        stub.creates[0]["pull"], "never",
        "--pull reaches the create"
    );
}

#[test]
fn an_unknown_pull_policy_is_a_usage_error() {
    let dir = common::temp_dir("run-pull");
    let run = rig(
        &dir,
        "https://127.0.0.1:1",
        &["run", "deepwriter", "--pull", "sometimes", "hi"],
    );
    assert_eq!(run.code, 2, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("missing, always or never"),
        "{}",
        run.stderr
    );
}

#[test]
fn headless_exit_codes_follow_the_turn() {
    let stub = Shared::default();
    let (url, _rt) = start(stub);
    let dir = common::temp_dir("run-codes");

    let failed = rig(&dir, &url, &["run", "deepwriter:latest", "fail"]);
    assert_eq!(failed.code, 1);
    assert!(
        failed.stderr.contains("model provider refused"),
        "{}",
        failed.stderr
    );

    let cancelled = rig(&dir, &url, &["run", "deepwriter:latest", "cancel"]);
    assert_eq!(cancelled.code, 130);

    let usage = rig(
        &dir,
        &url,
        &["run", "deepwriter:latest", "--new", "--name", "x", "hi"],
    );
    assert_eq!(usage.code, 2);

    // `@` names a runner; an unknown one that looks like a tag says so.
    let output = common::rig_in(&dir)
        .args(["run", "deepwriter@latest", "hi"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("did you mean deepwriter:latest"),
        "{stderr}"
    );

    let both = rig(&dir, &url, &["run", "deepwriter@prod", "hi"]);
    assert_eq!(both.code, 2);
}

#[test]
fn json_prints_updates_then_one_result_line() {
    let stub = Shared::default();
    let (url, _rt) = start(stub);
    let dir = common::temp_dir("run-json");

    let run = rig(&dir, &url, &["--json", "run", "deepwriter:latest", "hi"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines: Vec<Value> = run
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON object per line"))
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["sessionUpdate"], "tool_call");
    assert_eq!(lines[3]["result"]["stopReason"], "end_turn");
    assert_eq!(lines[3]["result"]["session"], "deepwriter");
}

#[test]
fn session_prompt_and_logs_use_the_same_renderer() {
    let stub = Shared::default();
    stub.lock().unwrap().sessions.push(json!({
        "id": "s1", "name": "notes", "agent": "deepwriter:latest",
        "backend": "nix", "status": "idle",
    }));
    let (url, _rt) = start(stub.clone());
    let dir = common::temp_dir("run-prompt");

    let prompt = rig(&dir, &url, &["session", "prompt", "notes", "hi"]);
    assert_eq!(prompt.code, 0, "stderr: {}", prompt.stderr);
    assert_eq!(prompt.stdout, "Hello there.\n");

    let missing = rig(&dir, &url, &["session", "prompt", "nope", "hi"]);
    assert_eq!(missing.code, 1);

    let logs = rig(&dir, &url, &["logs", "notes"]);
    assert_eq!(logs.code, 0, "stderr: {}", logs.stderr);
    assert_eq!(logs.stdout, "hello\n");
    assert!(logs.stderr.contains("› hi"), "{}", logs.stderr);

    let process = rig(&dir, &url, &["logs", "notes", "--process"]);
    assert_eq!(process.stdout, "booted\n");
}

#[test]
fn detach_prints_the_session_without_a_turn() {
    let stub = Shared::default();
    let (url, _rt) = start(stub.clone());
    let dir = common::temp_dir("run-detach");

    let run = rig(&dir, &url, &["run", "deepwriter:latest", "-d"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("deepwriter  idle"), "{}", run.stdout);
    assert!(stub.lock().unwrap().prompts.is_empty());
}

#[test]
fn an_image_file_goes_to_a_remote_runner_and_must_exist() {
    let dir = common::temp_dir("run-file");
    let file = dir.join("agent.rig");
    std::fs::write(&file, b"not an archive").unwrap();
    // A remote runner cannot read the file, so it is sent to `/v1/images`.
    // 0.0.0.0 is not a loopback address, so it counts as remote, and port 9
    // refuses at once; an address nobody answers waits out the 15 s timeout.
    let remote = rig(
        &dir,
        "https://0.0.0.0:9",
        &["run", file.to_str().unwrap(), "hi"],
    );
    assert_eq!(remote.code, 1, "stderr: {}", remote.stderr);
    assert!(remote.stderr.contains("/v1/images"), "{}", remote.stderr);

    let stub = Shared::default();
    let (url, _rt) = start(stub.clone());
    let missing = rig(&dir, &url, &["run", "./missing.rig", "hi"]);
    assert_eq!(missing.code, 2, "stderr: {}", missing.stderr);
    assert!(
        missing.stderr.contains("does not exist"),
        "{}",
        missing.stderr
    );

    let corrupt = rig(&dir, &url, &["run", file.to_str().unwrap(), "hi"]);
    assert_eq!(corrupt.code, 1, "stderr: {}", corrupt.stderr);
    assert!(
        stub.lock().unwrap().creates.is_empty(),
        "nothing is created from a bad file"
    );
}

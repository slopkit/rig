//! Shared state builder, request helpers and fixtures for the route tests.
//!
//! Every route group's tests drive the assembled router
//! ([`crate::router`]) through `tower::ServiceExt::oneshot`; that router,
//! the temp-dir `AppState` it takes, and the small request builders live here
//! once instead of in each test module.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use rig_runtime_core::session::{SessionSpec, SessionStatus};
use rig_runtime_core::sessions::{LifecycleDefaults, SessionRegistry};
use serde_json::json;
use tower::ServiceExt;

use crate::open_tokens;
use crate::router;
use crate::AppState;

/// A test's temp dir. Use it, not `crate::test_support::tempdir()`: a session the test
/// creates fills `store/` with store paths, whose directories are read-only,
/// and `TempDir` cannot remove those and says nothing. Each test run on CI
/// left 300M to 770M of agent closures in `/tmp` that way. A session create
/// also goes on copying in the background after its test returned, and puts
/// the directory back: every one is removed again when the process exits.
pub(crate) struct TestDir(Option<tempfile::TempDir>);

pub(crate) fn tempdir() -> std::io::Result<TestDir> {
    unsafe extern "C" {
        fn atexit(callback: extern "C" fn()) -> std::ffi::c_int;
    }
    static AT_EXIT: std::sync::Once = std::sync::Once::new();
    let dir = tempfile::tempdir()?;
    AT_EXIT.call_once(|| {
        // SAFETY: registers a plain `extern "C"` function with no arguments.
        unsafe {
            atexit(remove_test_dirs);
        }
    });
    if let Ok(mut dirs) = test_dirs().lock() {
        dirs.push(dir.path().to_path_buf());
    }
    Ok(TestDir(Some(dir)))
}

fn test_dirs() -> &'static std::sync::Mutex<Vec<std::path::PathBuf>> {
    static DIRS: std::sync::OnceLock<std::sync::Mutex<Vec<std::path::PathBuf>>> =
        std::sync::OnceLock::new();
    DIRS.get_or_init(Default::default)
}

extern "C" fn remove_test_dirs() {
    let Ok(dirs) = test_dirs().try_lock() else {
        return;
    };
    for dir in dirs.iter() {
        make_writable(dir);
        let _ = std::fs::remove_dir_all(dir);
    }
}

impl TestDir {
    pub(crate) fn path(&self) -> &std::path::Path {
        self.0.as_ref().expect("live temp dir").path()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            make_writable(dir.path());
            if let Err(err) = dir.close() {
                eprintln!("test dir left behind: {err}");
            }
        }
    }
}

/// Give the owner write and search on every directory under `path`, so
/// everything in it can be removed. Symlinks are not followed.
fn make_writable(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o700));
    }
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            make_writable(&entry.path());
        }
    }
}

/// The one `RIG_TRANSCRIPT_TOKENS` entry `test_state` configures.
pub(crate) const READER_TOKEN: &str = "transcript-reader-0123456789abcdef";

/// The agent mem's reader sees in a transcript.
pub(crate) const MEM_AGENT: &str = "agency-developer";

/// Point `RIG_USER_CONFIG` at a repository that refuses connections, once per
/// process, and return that config. Without it a test that creates a session
/// pulls the named agent from the default repository: hundreds of megabytes of
/// the published image, in the background, after the test has its answer.
pub(crate) fn dead_repository_config() -> &'static std::path::Path {
    static CONFIG: std::sync::OnceLock<tempfile::NamedTempFile> = std::sync::OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let file = tempfile::NamedTempFile::new().expect("config file");
            std::fs::write(file.path(), DEAD_REPOSITORY).expect("config");
            std::env::set_var("RIG_USER_CONFIG", file.path());
            file
        })
        .path()
}

/// The `repositories` line of [`dead_repository_config`].
pub(crate) const DEAD_REPOSITORY: &str = "repositories = [\"http://127.0.0.1:1\"]\n";

pub(crate) fn test_state(dir: &std::path::Path) -> AppState {
    dead_repository_config();
    let mut registry = SessionRegistry::new(
        dir,
        dir,
        LifecycleDefaults {
            idle_timeout_ms: 0,
            recycle_after_ms: 0,
        },
    )
    .expect("registry");
    registry.own_bridge();
    registry.set_homes(
        rig_runtime_core::homes::HomeLogins::parse("desk=desk-env").expect("home logins"),
    );
    let tokens = open_tokens("global-token", dir, &registry).expect("tokens");
    AppState {
        token: Arc::new("global-token".to_string()),
        registry,
        tokens: Arc::new(tokens),
        catalog: Arc::new(rig_core::registry::catalog::CatalogCache::default()),
        repositories: Arc::new(Vec::new()),
        data_dir: dir.to_path_buf(),
        transcript_dist: None,
        gc_grace_ms: 0,
        recycle_retention_ms: 0,
        transcript_tokens: Arc::new(vec![READER_TOKEN.to_string()]),
        gc_permits: Arc::new(tokio::sync::Semaphore::new(1)),
        device: Arc::new(rig_runtime_core::tokens::DeviceFlow::new()),
        plain: true,
        acp_http: Default::default(),
    }
}

pub(crate) fn seed_session(state: &AppState) -> String {
    seed_session_as(state, "repo.slopkit.dev/deepwriter:latest", None)
}

pub(crate) fn seed_session_as(state: &AppState, agent: &str, name: Option<&str>) -> String {
    let mut spec = SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.map(str::to_string),
        agent: agent.to_string(),
        backend: "nix".to_string(),
        work: None,
        workdir: None,
        guest_workdir: None,
        env: Default::default(),
        workspace: None,
        pull: Default::default(),
        home_seed: None,
        bag: None,
        creator_token: None,
        trigger_key: None,
    };
    state.registry.begin_create(&mut spec).expect("create").id
}

/// Seed a session and attach a filesystem (home + workdir) directly to the
/// store, so the data routes have something to read without a backend.
pub(crate) fn seed_session_with_fs(
    state: &AppState,
    data_dir: &std::path::Path,
    home: &std::path::Path,
    workdir: &std::path::Path,
) -> String {
    let mut spec = SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name: None,
        agent: "echo".to_string(),
        backend: "nix".to_string(),
        work: None,
        workdir: None,
        guest_workdir: None,
        env: Default::default(),
        workspace: None,
        pull: Default::default(),
        home_seed: None,
        bag: None,
        creator_token: None,
        trigger_key: None,
    };
    let id = state.registry.begin_create(&mut spec).expect("create").id;
    let store = rig_runtime_core::store::SessionStore::open(data_dir).expect("store");
    let mut record = store.get(&id).expect("get").expect("record");
    record.status = SessionStatus::Idle;
    record.fs = Some(rig_runtime_core::session_fs::SessionFs {
        home_dir: home.to_string_lossy().into_owned(),
        workdir_host_path: workdir.to_string_lossy().into_owned(),
        guest_workdir: rig_runtime_core::bwrap::GUEST_WORKDIR.to_string(),
        root_store_path: "/nix/store/does-not-exist".to_string(),
        nix_upper: None,
        nix_work: None,
        nix_state: None,
        nix_bin: None,
        materialize_path: None,
    });
    store.upsert(&record).expect("upsert");
    id
}

pub(crate) async fn call(
    state: AppState,
    request: Request<Body>,
) -> (StatusCode, serde_json::Value) {
    let response = router(state).oneshot(request).await.expect("router");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let value = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
    (status, value)
}

pub(crate) async fn call_raw(state: AppState, request: Request<Body>) -> (StatusCode, String) {
    let response = router(state).oneshot(request).await.expect("router");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    (status, String::from_utf8_lossy(&body).into_owned())
}

pub(crate) fn post(uri: &str, bearer: Option<&str>, body: &str) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(bearer) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    builder.body(Body::from(body.to_string())).expect("request")
}

pub(crate) fn get(uri: &str, bearer: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method("GET").uri(uri);
    if let Some(bearer) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    builder.body(Body::empty()).expect("request")
}

pub(crate) fn delete(uri: &str, bearer: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method("DELETE").uri(uri);
    if let Some(bearer) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    builder.body(Body::empty()).expect("request")
}

/// A GET carrying `token` in the web UI's token cookie, as a browser would.
pub(crate) fn get_with_cookie(uri: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .header(
            header::COOKIE,
            format!("{}={token}", rig_runtime_core::web::TOKEN_COOKIE),
        )
        .body(Body::empty())
        .expect("request")
}

pub(crate) fn upload_request(uri: &str, bearer: &str, bytes: Vec<u8>) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .body(Body::from(bytes))
        .expect("request")
}

pub(crate) fn form_request(uri: &str, body: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    // `Request::builder().header(..)` appends, so setting an empty cookie
    // first and the token second would leave two `Cookie` headers and
    // `headers.get` would return the empty one — a 401 that looks like an
    // auth failure but is a test bug.
    if let Some(token) = token {
        builder = builder.header(
            header::COOKIE,
            format!("{}={token}", rig_runtime_core::web::TOKEN_COOKIE),
        );
    }
    builder
        .body(Body::from(body.to_string()))
        .expect("form request")
}

/// The status a real HTTP/1.1 server answers a WebSocket handshake on `uri`
/// with. `oneshot` cannot test these routes: without hyper's upgrade hook
/// the extractor refuses (426) before the handler's own auth runs.
pub(crate) async fn ws_handshake_status(state: AppState, uri: &str, bearer: Option<&str>) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move { axum::serve(listener, router(state)).await });
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let auth = bearer
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    let request = format!(
            "GET {uri} HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{auth}\r\n"
        );
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut line = Vec::new();
    let read = async {
        let mut byte = [0u8; 1];
        while !line.ends_with(b"\r\n") {
            stream.read_exact(&mut byte).await.expect("read");
            line.push(byte[0]);
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), read)
        .await
        .expect("a status line");
    server.abort();
    let line = String::from_utf8_lossy(&line).into_owned();
    line.split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status in {line:?}"))
}

/// Frames slopkit/mem's reader is tested with (`crates/mem-core/tests/steps.rs`).
pub(crate) fn mem_frames() -> Vec<(&'static str, serde_json::Value)> {
    vec![
        (
            "2026-12-09T09:00:01.000Z",
            json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "go"}}),
        ),
        (
            "2026-12-09T09:00:02.500Z",
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ok"}}),
        ),
        (
            "2026-12-09T09:00:03.000Z",
            json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "bash", "status": "in_progress", "rawInput": {"command": "cargo test"}}),
        ),
        (
            "2026-12-09T09:00:03.600Z",
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "ok: 3 passed"}}]}),
        ),
    ]
}

pub(crate) fn seed_frames(dir: &std::path::Path, id: &str) {
    let store = rig_runtime_core::store::SessionStore::open(dir).expect("store");
    for (at, update) in mem_frames() {
        store
            .append_session_update(id, at, &update)
            .expect("append");
    }
}

/// mem parses `at` with `chrono::DateTime::parse_from_rfc3339`; rig writes
/// `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub(crate) fn is_millis_rfc3339(value: &serde_json::Value) -> bool {
    let Some(s) = value.as_str() else {
        return false;
    };
    chrono::DateTime::parse_from_rfc3339(s).is_ok()
        && s.len() == "2026-12-09T09:00:01.000Z".len()
        && s.as_bytes()[19] == b'.'
        && s.ends_with('Z')
}

pub(crate) fn git_available() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok()
}

/// Whether git runs in the session sandbox here. Git always runs in a bwrap
/// ([`rig_runtime_core::session_git::git_output`]), which a CI runner without
/// unprivileged user namespaces or bwrap cannot start; tests that read git
/// output skip there, as they do without git.
pub(crate) fn sandboxed_git_available() -> bool {
    if !git_available() {
        return false;
    }
    let Ok(dir) = crate::test_support::tempdir() else {
        return false;
    };
    rig_runtime_core::session_git::git_output(dir.path(), None, &["--version"])
        .map(|output| output.status.success())
        .unwrap_or(false)
}

pub(crate) fn init_repo(dir: &std::path::Path) {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    std::fs::write(dir.join("tracked.txt"), "one\n").unwrap();
    git(&["add", "tracked.txt"]);
    git(&["commit", "-qm", "init"]);
}

pub(crate) fn put(uri: &str, bearer: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("PUT")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .body(Body::from(body.to_string()))
        .expect("request")
}

/// Mint a JWT as the administrator; returns `(token, jti)`.
pub(crate) async fn mint_jwt(state: &AppState, body: serde_json::Value) -> (String, String) {
    let (status, minted) = call(
        state.clone(),
        post("/v1/tokens", Some("global-token"), &body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{minted}");
    (
        minted["token"].as_str().unwrap().to_string(),
        minted["id"].as_str().unwrap().to_string(),
    )
}

/// A connect link's token: redeem a fresh ticket.
pub(crate) async fn connect_token(state: &AppState) -> String {
    let (_, ticket) = call(
        state.clone(),
        post("/v1/connect-tickets", Some("global-token"), ""),
    )
    .await;
    let (status, body) = call(
        state.clone(),
        post(
            "/v1/connect-tickets/redeem",
            None,
            &json!({ "ticket": ticket["ticket"] }).to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    body["token"].as_str().unwrap().to_string()
}

/// A `creating` session as the spec's creator would leave it, set to
/// `status` without running the create.
pub(crate) fn seed_owned(
    state: &AppState,
    dir: &std::path::Path,
    bag: Option<rig_runtime_core::session::SessionBag>,
    creator_token: Option<String>,
    status: SessionStatus,
) -> String {
    let mut spec = SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name: None,
        agent: "echo".to_string(),
        backend: "nix".to_string(),
        work: None,
        workdir: None,
        guest_workdir: None,
        env: Default::default(),
        workspace: None,
        pull: Default::default(),
        home_seed: None,
        bag,
        creator_token,
        trigger_key: None,
    };
    let id = state.registry.begin_create(&mut spec).expect("create").id;
    let store = rig_runtime_core::store::SessionStore::open(dir).expect("store");
    let mut record = store.get(&id).unwrap().unwrap();
    record.status = status;
    store.upsert(&record).unwrap();
    id
}

/// Send one JSON-RPC message to `/v1/acp` over HTTP.
pub(crate) fn acp_post(
    token: &str,
    connection: Option<&str>,
    body: serde_json::Value,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/v1/acp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if let Some(connection) = connection {
        builder = builder.header("acp-connection-id", connection);
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

/// Read the connection's SSE stream until the answer to request `id`.
pub(crate) async fn acp_answer(
    state: &AppState,
    token: &str,
    connection: &str,
    id: u64,
) -> serde_json::Value {
    use futures_util::StreamExt as _;
    let request = Request::builder()
        .method("GET")
        .uri("/v1/acp")
        .header(header::ACCEPT, "text/event-stream")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header("acp-connection-id", connection)
        .body(Body::empty())
        .unwrap();
    let response = router(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let mut buffer = String::new();
    loop {
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
            .await
            .expect("an answer in time")
            .expect("a chunk")
            .expect("a body");
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        for line in buffer.lines() {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(data.trim()) {
                if value["id"] == json!(id) && value.get("method").is_none() {
                    return value;
                }
            }
        }
    }
}

#[test]
fn a_test_dir_removes_read_only_store_paths() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let store = path.join("store/nix/store/abc-root/bin");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("tool"), "x").unwrap();
    for dir in [store.as_path(), store.parent().unwrap()] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    let work = path.join("sessions/s/nix/work/work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::set_permissions(&work, std::fs::Permissions::from_mode(0o000)).unwrap();
    drop(dir);
    assert!(!path.exists(), "{} was left behind", path.display());
}

/// A create of `agent` with nothing else said.
pub(crate) fn spec_named(agent: &str) -> rig_runtime_core::session::SessionSpec {
    rig_runtime_core::session::SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name: None,
        agent: agent.to_string(),
        backend: "nix".to_string(),
        work: None,
        workdir: None,
        guest_workdir: None,
        env: Default::default(),
        workspace: None,
        pull: Default::default(),
        home_seed: None,
        bag: None,
        creator_token: None,
        trigger_key: None,
    }
}

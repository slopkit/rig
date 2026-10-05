use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};
use rig_core::core::error::RigError;
use rig_runtime_core::{
    config::RuntimeConfig,
    schemas::parse_workdir_spec,
    session::{SessionRecord, SessionSpec, SessionStatus, SessionWork},
    sessions::SessionRegistry,
    version::{RUNTIME_VERSION, SERVICE},
};
use serde::Deserialize;
use serde_json::json;

mod acp_transport;
mod web;
mod webhooks;
mod ws;

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) token: Arc<String>,
    pub(crate) registry: Arc<SessionRegistry>,
    pub(crate) login_tickets: Arc<rig_runtime_core::web::LoginTicketStore>,
    pub(crate) data_dir: PathBuf,
    pub(crate) transcript_dist: Option<PathBuf>,
    pub(crate) gc_grace_ms: u64,
    pub(crate) recycle_retention_ms: u64,
    /// One bound shared by the reaper and the manual `POST /v1/gc` handler, so
    /// scheduled and manual passes never run more than the configured number at
    /// once.
    pub(crate) gc_permits: Arc<tokio::sync::Semaphore>,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // rustls 0.23 cannot pick a process CryptoProvider when more than one
    // provider crate is linked; select ring explicitly before any TLS setup.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let config = match RuntimeConfig::from_env() {
        Ok(config) => config,
        Err(err) => exit_with(format!("{SERVICE}: {err}")),
    };
    if let Err(err) = config.validate() {
        exit_with(format!("{SERVICE}: {err}"));
    }
    let workspace_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let registry = match SessionRegistry::new(
        &config.data_dir,
        &workspace_root,
        rig_runtime_core::sessions::LifecycleDefaults {
            idle_timeout_ms: config.session_idle_timeout_ms,
            recycle_after_ms: config.session_recycle_after_ms,
        },
    ) {
        Ok(registry) => registry,
        Err(err) => exit_with(format!("{SERVICE}: {err}")),
    };
    tracing::info!(
        "{} {} listening on :{} (plain={})",
        SERVICE,
        RUNTIME_VERSION,
        config.port,
        config.plain
    );

    // Resume persisted sessions in the background, before serving.
    let recover = registry.clone();
    tokio::spawn(async move { recover.recover().await });

    let transcript_dist = std::env::var("RIG_TRANSCRIPT_DIST")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            let candidate = workspace_root.join("runtime/web-transcript/dist");
            candidate.exists().then_some(candidate)
        });
    let gc_permits = Arc::new(tokio::sync::Semaphore::new(
        config.gc_max_concurrency.max(1),
    ));
    let state = AppState {
        token: Arc::new(config.token.clone()),
        registry,
        login_tickets: Arc::new(rig_runtime_core::web::LoginTicketStore::default()),
        data_dir: config.data_dir.clone(),
        transcript_dist,
        gc_grace_ms: config.gc_grace_ms,
        recycle_retention_ms: config.recycle_retention_ms,
        gc_permits: gc_permits.clone(),
    };
    let reaper = state.registry.clone();
    let tick = config.lifecycle_tick_ms;
    let gc_grace_ms = state.gc_grace_ms;
    let recycle_retention_ms = state.recycle_retention_ms;
    let permits = gc_permits;
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(tick.max(1000)));
        loop {
            interval.tick().await;
            match reaper.run_lifecycle_pass(chrono::Utc::now()).await {
                Ok(report) if report.archived > 0 || report.recycled > 0 => {
                    tracing::info!(
                        "lifecycle pass: archived={} recycled={}",
                        report.archived,
                        report.recycled
                    );
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("lifecycle pass failed: {}", err.message),
            }
            let permit = permits.clone().acquire_owned().await;
            let registry = reaper.clone();
            let grace = std::time::Duration::from_millis(gc_grace_ms);
            let retention = std::time::Duration::from_millis(recycle_retention_ms);
            tokio::spawn(async move {
                let _permit = permit;
                let _ =
                    tokio::task::spawn_blocking(move || registry.gc_pass(grace, retention)).await;
            });
        }
    });

    let shutdown_state = state.clone();
    let app = router(state);

    let grace = shutdown_grace();
    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    let result = if config.plain {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                let state = shutdown_state.clone();
                axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        wait_for_signal().await;
                        tracing::info!("shutdown signal received; draining sessions");
                        state.registry.shutdown(grace).await;
                    })
                    .await
                    .map_err(|e| e.to_string())
            }
            Err(err) => Err(err.to_string()),
        }
    } else {
        serve_tls(
            addr,
            config.tls_cert.as_deref(),
            config.tls_key.as_deref(),
            app,
            shutdown_state,
            grace,
        )
        .await
    };
    if let Err(err) = result {
        exit_with(format!("{SERVICE}: {err}"));
    }
}

/// Drain window for session services on SIGTERM. Keep it below the k8s
/// `terminationGracePeriodSeconds` (30s default) so the runtime exits before
/// the SIGKILL.
fn shutdown_grace() -> std::time::Duration {
    let ms = std::env::var("RIG_SHUTDOWN_GRACE_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(25_000);
    std::time::Duration::from_millis(ms)
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(stream) => stream,
            Err(err) => {
                tracing::warn!("cannot watch SIGTERM: {err}");
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn serve_tls(
    addr: SocketAddr,
    cert: Option<&std::path::Path>,
    key: Option<&std::path::Path>,
    app: Router,
    state: AppState,
    grace: std::time::Duration,
) -> Result<(), String> {
    let (cert, key) = match (cert, key) {
        (Some(cert), Some(key)) => (cert, key),
        _ => return Err("TLS requires RIG_TLS_CERT and RIG_TLS_KEY".to_string()),
    };
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key)
        .await
        .map_err(|e| format!("cannot load TLS cert/key: {e}"))?;
    let handle = axum_server::Handle::new();
    let shutdown_handle = handle.clone();
    tokio::spawn(async move {
        wait_for_signal().await;
        tracing::info!("shutdown signal received; draining sessions");
        state.registry.shutdown(grace).await;
        shutdown_handle.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
    });
    axum_server::bind_rustls(addr, tls)
        .handle(handle)
        .serve(app.into_make_service())
        .await
        .map_err(|e| e.to_string())
}

fn exit_with(message: String) -> ! {
    eprintln!("{message}");
    std::process::exit(1)
}

fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/sessions", post(create_session).get(list_sessions))
        .route("/sessions/by-name/{name}", get(get_by_name))
        .route("/sessions/{id}", get(get_session).delete(delete_session))
        .route("/sessions/{id}/suspend", post(suspend_session))
        .route("/sessions/{id}/resume", post(resume_session))
        .route("/sessions/{id}/stop", post(stop_session))
        .route("/sessions/{id}/attach", get(attach_info))
        .route("/sessions/{id}/shell", get(shell_info))
        .route("/sessions/{id}/acp", post(acp_request))
        .route("/gc", post(run_gc))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer,
        ))
        .merge(
            Router::new()
                .route("/sessions/{id}/logs/ws", get(ws::logs_ws))
                .route("/sessions/{id}/attach/ws", get(ws::attach_ws))
                .route("/sessions/{id}/shell/ws", get(ws::shell_ws)),
        );

    let web = web::routes(state.clone());
    let acp = acp_transport::acp_router(
        state.registry.clone(),
        std::env::var("RIG_DEFAULT_AGENT").ok(),
    )
    .layer(middleware::from_fn_with_state(
        state.clone(),
        require_bearer,
    ));
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/agents/{agent}/{*route}", post(webhooks::webhook))
        .nest("/v1", api)
        .merge(web)
        .with_state(state)
        .merge(acp)
}

async fn healthz() -> impl IntoResponse {
    Json(json!({ "ok": true, "service": SERVICE, "version": RUNTIME_VERSION }))
}

async fn run_gc(State(state): State<AppState>) -> Response {
    // Take the same permit the reaper uses so a manual pass cannot run
    // alongside a scheduled one.
    let permit = match state.gc_permits.clone().acquire_owned().await {
        Ok(permit) => permit,
        Err(_) => {
            return internal(RigError::new("gc semaphore closed"));
        }
    };
    let registry = state.registry.clone();
    let grace = std::time::Duration::from_millis(state.gc_grace_ms);
    let retention = std::time::Duration::from_millis(state.recycle_retention_ms);
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        registry.gc_pass(grace, retention)
    })
    .await
    {
        Ok(report) => Json(json!(report)).into_response(),
        Err(err) => internal(RigError::new(format!("gc task failed: {err}"))),
    }
}

async fn require_bearer(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if authorized(&state.token, request.headers()) {
        next.run(request).await
    } else {
        (StatusCode::UNAUTHORIZED, "unauthorized\n").into_response()
    }
}

pub(crate) fn authorized(token: &str, headers: &HeaderMap) -> bool {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(bearer) = value.strip_prefix("Bearer ") {
            if constant_time_eq(token, bearer.trim()) {
                return true;
            }
        }
    }
    if let Some(cookie) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for part in cookie.split(';') {
            if let Some(value) = part.trim().strip_prefix("rig-runtime-token=") {
                if constant_time_eq(token, value) {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSessionBody {
    name: Option<String>,
    agent: String,
    backend: Option<String>,
    work: Option<SessionWork>,
    workdir: Option<serde_json::Value>,
    env: Option<BTreeMap<String, String>>,
}

async fn create_session(
    State(state): State<AppState>,
    Json(body): Json<CreateSessionBody>,
) -> Response {
    let backend = body.backend.unwrap_or_else(|| "nix".to_string());
    let mut spec = SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name: body.name,
        agent: body.agent,
        backend,
        work: body.work,
        workdir: body.workdir.as_ref().and_then(parse_workdir_spec),
        env: body.env.unwrap_or_default(),
    };
    let record = match state.registry.begin_create(&mut spec) {
        Ok(record) => record,
        Err(err) => return conflict_or_internal(err),
    };
    let registry = state.registry.clone();
    let create_spec = spec.clone();
    tokio::spawn(async move { registry.run_create(create_spec).await });
    (StatusCode::CREATED, Json(record)).into_response()
}

async fn list_sessions(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let include = params.get("include").map(String::as_str).unwrap_or("");
    match state.registry.list() {
        Ok(sessions) => {
            let sessions =
                rig_runtime_core::session::filter_sessions_for_include(sessions, include);
            Json(json!({ "sessions": sessions })).into_response()
        }
        Err(err) => internal(err),
    }
}

async fn get_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.registry.get(&id) {
        Ok(Some(record)) => Json(record).into_response(),
        Ok(None) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

async fn get_by_name(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    match state.registry.get_by_name(&name) {
        Ok(Some(record)) => Json(record).into_response(),
        Ok(None) => not_found("session", &name),
        Err(err) => internal(err),
    }
}

async fn delete_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.registry.delete(&id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

async fn suspend_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.registry.suspend(&id).await {
        Ok(record) => Json(record).into_response(),
        Err(err) => bad_request_or_not_found(err),
    }
}

async fn resume_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.registry.resume(&id).await {
        Ok(record) => Json(record).into_response(),
        Err(err) => bad_request_or_not_found(err),
    }
}

async fn stop_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.registry.stop(&id).await {
        Ok(record) => Json(record).into_response(),
        Err(err) => bad_request_or_not_found(err),
    }
}

fn socket_info(session: &SessionRecord, websocket_path: String, note: Option<String>) -> Response {
    if !session.status.is_live() {
        return (
            StatusCode::CONFLICT,
            format!("session {} is {}", session.id, session.status.as_str()),
        )
            .into_response();
    }
    Json(json!({
        "mode": "tty",
        "status": session.status.as_str(),
        "sessionId": session.id,
        "name": session.name,
        "websocketPath": websocket_path,
        "live": matches!(session.status, SessionStatus::Running | SessionStatus::Idle),
        "note": note,
    }))
    .into_response()
}

async fn attach_info(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.registry.resolve(&id) {
        Ok(Some(session)) => {
            let path = format!("/v1/sessions/{}/attach/ws", session.id);
            let has_process =
                rig_runtime_core::session_services::session_has_agent_process(&session.id)
                    || rig_runtime_core::session_processes::session_has_processes(&session.id);
            let note = (!has_process).then(|| "no agent process".to_string());
            socket_info(&session, path, note)
        }
        Ok(None) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

async fn shell_info(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.registry.resolve(&id) {
        Ok(Some(session)) => {
            let path = format!("/v1/sessions/{}/shell/ws", session.id);
            socket_info(&session, path, None)
        }
        Ok(None) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

async fn acp_request(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<serde_json::Value>,
) -> Response {
    let session = match state.registry.resolve(&id) {
        Ok(Some(session)) => session,
        Ok(None) => return not_found("session", &id),
        Err(err) => return internal(err),
    };
    if request.get("method").and_then(|m| m.as_str()) == Some("session/prompt")
        && !matches!(
            session.status,
            SessionStatus::Running | SessionStatus::Idle | SessionStatus::Archived
        )
    {
        return (
            StatusCode::CONFLICT,
            format!("session {} is {}", session.id, session.status.as_str()),
        )
            .into_response();
    }
    let bridge = state.registry.bridge().clone();
    let registry = state.registry.clone();
    let response = {
        let prompt_session = session.clone();
        rig_runtime_core::acp::handle_acp_request(
            &bridge,
            &session,
            &request,
            move |prompt, context| {
                let registry = registry.clone();
                let session = prompt_session.clone();
                async move {
                    let work = SessionWork {
                        prompt: Some(prompt),
                        context,
                    };
                    let bridge = registry.bridge().clone();
                    rig_runtime_core::session_turn::enqueue_session_turn(
                        &session,
                        Some(&work),
                        &bridge,
                        |on_update| {
                            let session = session.clone();
                            let work = work.clone();
                            async move {
                                rig_runtime_core::harness_runner::run_session_harness(
                                    &session,
                                    Some(&work),
                                    Some(on_update),
                                    None,
                                )
                                .await
                                .unwrap_or_else(|err| {
                                    rig_runtime_core::harness_runner::HarnessRunResult {
                                        code: 1,
                                        stop_reason: "error".into(),
                                        output: err.message,
                                        transient: true,
                                        ..Default::default()
                                    }
                                })
                            }
                        },
                    )
                    .await
                }
            },
        )
        .await
    };
    Json(response).into_response()
}

fn not_found(kind: &str, id: &str) -> Response {
    (StatusCode::NOT_FOUND, format!("{kind} '{id}' not found\n")).into_response()
}

fn conflict_or_internal(err: rig_core::core::error::RigError) -> Response {
    if err.message.contains("already exists") {
        (StatusCode::CONFLICT, format!("{}\n", err.message)).into_response()
    } else {
        internal(err)
    }
}

fn bad_request_or_not_found(err: rig_core::core::error::RigError) -> Response {
    if err.message.contains("not found") {
        (StatusCode::NOT_FOUND, format!("{}\n", err.message)).into_response()
    } else {
        (StatusCode::BAD_REQUEST, format!("{}\n", err.message)).into_response()
    }
}

fn internal(err: rig_core::core::error::RigError) -> Response {
    tracing::error!("{err}");
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")).into_response()
}

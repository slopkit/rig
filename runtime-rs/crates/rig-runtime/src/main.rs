use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};
use rig_runtime_core::{config::RuntimeConfig, session::SessionRecord, store::SessionStore};
use serde::Deserialize;
use serde_json::json;

pub const SERVICE: &str = "rig-runtime";
pub const RUNTIME_VERSION: &str = env!("RIG_RUNTIME_VERSION");

#[derive(Clone)]
struct AppState {
    token: Arc<String>,
    store: SessionStore,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let config = match RuntimeConfig::from_env() {
        Ok(config) => config,
        Err(err) => exit_with(format!("{SERVICE}: {err}")),
    };
    if let Err(err) = config.validate() {
        exit_with(format!("{SERVICE}: {err}"));
    }
    let store = match SessionStore::open(&config.data_dir) {
        Ok(store) => store,
        Err(err) => exit_with(format!("{SERVICE}: {err}")),
    };
    tracing::info!(
        "{} {} listening on :{} (plain={})",
        SERVICE,
        RUNTIME_VERSION,
        config.port,
        config.plain
    );

    let state = AppState {
        token: Arc::new(config.token.clone()),
        store,
    };
    let app = router(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    let result = if config.plain {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => axum::serve(listener, app).await.map_err(|e| e.to_string()),
            Err(err) => Err(err.to_string()),
        }
    } else {
        serve_tls(
            addr,
            config.tls_cert.as_deref(),
            config.tls_key.as_deref(),
            app,
        )
        .await
    };
    if let Err(err) = result {
        exit_with(format!("{SERVICE}: {err}"));
    }
}

async fn serve_tls(
    addr: SocketAddr,
    cert: Option<&std::path::Path>,
    key: Option<&std::path::Path>,
    app: Router,
) -> Result<(), String> {
    let (cert, key) = match (cert, key) {
        (Some(cert), Some(key)) => (cert, key),
        _ => return Err("TLS requires RIG_TLS_CERT and RIG_TLS_KEY".to_string()),
    };
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key)
        .await
        .map_err(|e| format!("cannot load TLS cert/key: {e}"))?;
    axum_server::bind_rustls(addr, tls)
        .serve(app.into_make_service())
        .await
        .map_err(|e| e.to_string())
}

fn exit_with(message: String) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}

fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/sessions", post(create_session).get(list_sessions))
        .route("/sessions/by-name/{name}", get(get_by_name))
        .route("/sessions/{id}", get(get_session).delete(delete_session))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer,
        ));

    Router::new()
        .route("/healthz", get(healthz))
        .nest("/v1", api)
        .with_state(state)
}

async fn healthz() -> impl IntoResponse {
    Json(json!({ "ok": true, "service": SERVICE, "version": RUNTIME_VERSION }))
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

fn authorized(token: &str, headers: &HeaderMap) -> bool {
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

fn constant_time_eq(a: &str, b: &str) -> bool {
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
}

async fn create_session(
    State(state): State<AppState>,
    Json(body): Json<CreateSessionBody>,
) -> Response {
    let backend = body.backend.unwrap_or_else(|| "nix".to_string());
    if backend != "nix" && backend != "firecracker" {
        return (
            StatusCode::BAD_REQUEST,
            format!("unknown backend '{backend}'\n"),
        )
            .into_response();
    }
    if let Some(name) = body.name.as_deref() {
        match state.store.get_by_name(name) {
            Ok(Some(_)) => {
                return (StatusCode::CONFLICT, "session name already exists\n").into_response()
            }
            Ok(None) => {}
            Err(err) => return internal(err),
        }
    }
    let record = SessionRecord::new(
        uuid::Uuid::new_v4().to_string(),
        body.name,
        body.agent,
        backend,
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    );
    if let Err(err) = state.store.upsert(&record) {
        return internal(err);
    }
    (StatusCode::CREATED, Json(record)).into_response()
}

async fn list_sessions(State(state): State<AppState>) -> Response {
    match state.store.list() {
        Ok(sessions) => Json(json!({ "sessions": sessions })).into_response(),
        Err(err) => internal(err),
    }
}

async fn get_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.store.get(&id) {
        Ok(Some(record)) => Json(record).into_response(),
        Ok(None) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

async fn get_by_name(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    match state.store.get_by_name(&name) {
        Ok(Some(record)) => Json(record).into_response(),
        Ok(None) => not_found("session", &name),
        Err(err) => internal(err),
    }
}

async fn delete_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.store.delete(&id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

fn not_found(kind: &str, id: &str) -> Response {
    (StatusCode::NOT_FOUND, format!("{kind} '{id}' not found\n")).into_response()
}

fn internal(err: rig_core::core::error::RigError) -> Response {
    tracing::error!("{err}");
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")).into_response()
}

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};
use rig_core::core::error::RigError;
use rig_core::registry::pull::load_user_repositories;
use rig_runtime_core::sessions::ShutdownBudget;
use rig_runtime_core::tokens::{scope, Token, TokenSpec, TokenStore};
use rig_runtime_core::{
    config::RuntimeConfig,
    schemas::parse_workdir_spec,
    session::{SessionRecord, SessionSpec, SessionStatus, SessionWork},
    sessions::SessionRegistry,
    version::{runtime_version, SERVICE},
};
use serde::Deserialize;
use serde_json::json;

mod acp_transport;
mod prompt_stream;
mod reject;
mod runner;
mod ssh_server;
mod store_push;
mod token_routes;
mod web;
mod webhooks;
mod ws;

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) token: Arc<String>,
    pub(crate) registry: Arc<SessionRegistry>,
    /// Every credential the runtime issues, plus the administrative token.
    pub(crate) tokens: Arc<TokenStore>,
    /// One shared, short-TTL catalog cache: the Start session form lists what
    /// the configured repositories publish without fetching per page load.
    pub(crate) catalog: Arc<rig_core::registry::catalog::CatalogCache>,
    /// The repository list the catalog cache reads. Production resolves it once
    /// from the user-global config (`load_user_repositories`); tests point it at
    /// a stub server without touching the process environment.
    pub(crate) repositories: Arc<Vec<String>>,
    pub(crate) data_dir: PathBuf,
    pub(crate) transcript_dist: Option<PathBuf>,
    pub(crate) gc_grace_ms: u64,
    pub(crate) recycle_retention_ms: u64,
    /// `RIG_TRANSCRIPT_TOKENS`: secrets that read `GET /v1/transcripts/{id}`
    /// and nothing else. They are not in `tokens`, so every other route's
    /// check refuses them.
    pub(crate) transcript_tokens: Arc<Vec<String>>,
    /// One bound shared by the reaper and the manual `POST /v1/gc` handler, so
    /// scheduled and manual passes never run more than the configured number at
    /// once.
    pub(crate) gc_permits: Arc<tokio::sync::Semaphore>,
    /// Pending `rig runner add` logins.
    pub(crate) device: Arc<rig_runtime_core::tokens::DeviceFlow>,
    /// The listener speaks plain HTTP (behind a proxy, or a test).
    pub(crate) plain: bool,
    /// `/v1/acp` over HTTP for non-administrative tokens: one router each.
    pub(crate) acp_http: Arc<acp_transport::HttpRouters>,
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
    registry.set_transcript_retention(std::time::Duration::from_millis(
        config.transcript_retention_ms,
    ));
    registry.set_unbound_ttl(std::time::Duration::from_millis(
        config.unbound_session_ttl_ms,
    ));
    registry.set_stopped_archive_after(std::time::Duration::from_millis(
        config.session_stopped_archive_after_ms,
    ));
    tracing::info!(
        "{} {} listening on :{} (plain={})",
        SERVICE,
        runtime_version(),
        config.port,
        config.plain
    );
    tracing::info!(
        "transcript retention {} ms, {} transcript reader token(s)",
        config.transcript_retention_ms,
        config.transcript_tokens.len()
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
    let tokens = match open_tokens(&config.token, &config.data_dir, &registry) {
        Ok(tokens) => tokens,
        Err(err) => exit_with(format!("{SERVICE}: {err}")),
    };
    let state = AppState {
        token: Arc::new(config.token.clone()),
        registry,
        tokens: Arc::new(tokens),
        catalog: Arc::new(rig_core::registry::catalog::CatalogCache::default()),
        repositories: Arc::new(load_user_repositories()),
        data_dir: config.data_dir.clone(),
        transcript_dist,
        gc_grace_ms: config.gc_grace_ms,
        recycle_retention_ms: config.recycle_retention_ms,
        transcript_tokens: Arc::new(config.transcript_tokens.clone()),
        gc_permits: gc_permits.clone(),
        device: Arc::new(rig_runtime_core::tokens::DeviceFlow::new()),
        plain: config.plain,
        acp_http: Default::default(),
    };
    let reaper = state.registry.clone();
    let reaper_tokens = state.tokens.clone();
    let tick = config.lifecycle_tick_ms;
    let gc_grace_ms = state.gc_grace_ms;
    let recycle_retention_ms = state.recycle_retention_ms;
    let permits = gc_permits;
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(tick.max(1000)));
        loop {
            interval.tick().await;
            match reaper.run_lifecycle_pass(chrono::Utc::now()).await {
                Ok(report) if report.archived > 0 || report.recycled > 0 || report.unbound > 0 => {
                    tracing::info!(
                        "lifecycle pass: archived={} recycled={} unbound={}",
                        report.archived,
                        report.recycled,
                        report.unbound
                    );
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("lifecycle pass failed: {}", err.message),
            }
            // A session that ended (or vanished) must not leave live tokens
            // behind. Archived sessions stay resumable, so their tokens survive.
            let live: std::collections::HashSet<String> = reaper
                .list()
                .unwrap_or_default()
                .into_iter()
                .filter(|session| {
                    session.status.is_live() || matches!(session.status, SessionStatus::Archived)
                })
                .map(|session| session.id)
                .collect();
            reaper_tokens.retain_sessions(|id| live.contains(id));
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
    #[cfg(unix)]
    {
        let socket = rig_core::runner::runtime_socket_path(&config.data_dir);
        let local = router(state.clone());
        let token = config.token.clone();
        tokio::spawn(async move {
            if let Err(err) = serve_unix(&socket, local, token).await {
                tracing::warn!("no Unix socket at {}: {err}", socket.display());
            }
        });
    }
    if let Some(addr) = std::env::var("RIG_SSH_LISTEN")
        .ok()
        .filter(|v| !v.is_empty())
    {
        let app = router(state.clone());
        let ssh_state = state.clone();
        tokio::spawn(async move {
            if let Err(err) = ssh_server::serve(addr, ssh_state, app).await {
                tracing::warn!("no SSH server: {err}");
            }
        });
    }
    let app = router(state);

    let budget = ShutdownBudget {
        turn_grace: shutdown_turn_grace(),
        service_grace: shutdown_grace(),
    };
    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    let result = if config.plain {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                let state = shutdown_state.clone();
                axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        wait_for_signal().await;
                        tracing::info!("shutdown signal received; draining sessions");
                        state.registry.shutdown(budget).await;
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
            budget,
        )
        .await
    };
    if let Err(err) = result {
        exit_with(format!("{SERVICE}: {err}"));
    }
}

/// How long turns already running may finish after SIGTERM, before their
/// services are stopped. A turn that outlives it is replayed after the restart
/// (HTTP `pendingTurn`) or resumes its harness conversation (`session/load`).
fn shutdown_turn_grace() -> std::time::Duration {
    let ms = std::env::var("RIG_SHUTDOWN_TURN_GRACE_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(60_000);
    std::time::Duration::from_millis(ms)
}

/// Drain window for session services on SIGTERM. `turn_grace + service_grace`
/// must stay below the pod's `terminationGracePeriodSeconds`, or k8s SIGKILLs
/// the runtime before it finishes draining.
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
    budget: ShutdownBudget,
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
        state.registry.shutdown(budget).await;
        shutdown_handle.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
    });
    axum_server::bind_rustls(addr, tls)
        .handle(handle)
        .serve(app.into_make_service())
        .await
        .map_err(|e| e.to_string())
}

/// The runtime's own Unix socket. Only this user can open it (mode 0600), so
/// a peer is the operator: every request is administrative, exactly as if it
/// carried the configured token. `rig runner dial-stdio` bridges it to stdio,
/// which is how `ssh host rig runner dial-stdio` reaches a runner through the
/// host's own sshd.
#[cfg(unix)]
async fn serve_unix(path: &std::path::Path, app: Router, token: String) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // A socket left by a runtime that died is in the way; a live one answers.
    if tokio::net::UnixStream::connect(path).await.is_ok() {
        return Err("another runtime is listening there".into());
    }
    let _ = std::fs::remove_file(path);
    let listener = tokio::net::UnixListener::bind(path).map_err(|e| e.to_string())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    let bearer: axum::http::HeaderValue = format!("Bearer {token}")
        .parse()
        .map_err(|_| "the runtime token is not a valid header value".to_string())?;
    let app = app.layer(middleware::from_fn(
        move |mut request: axum::extract::Request, next: Next| {
            let bearer = bearer.clone();
            async move {
                request.headers_mut().insert(header::AUTHORIZATION, bearer);
                next.run(request).await
            }
        },
    ));
    tracing::info!("listening on {}", path.display());
    axum::serve(listener, app).await.map_err(|e| e.to_string())
}

/// Every credential store: opaque durable tokens in `runner/tokens.json`, JWT
/// tokens and their bags in `runner/tokens/` and `runner/revoked.json`.
fn open_tokens(
    global: &str,
    data_dir: &std::path::Path,
    registry: &SessionRegistry,
) -> Result<TokenStore, RigError> {
    let runner_dir = data_dir.join("runner");
    let bags =
        rig_runtime_core::token_bags::TokenBags::load(registry.identity().clone(), &runner_dir)?;
    Ok(TokenStore::with_durable_file(
        global.to_string(),
        TokenStore::DEFAULT_SESSION_TTL_MS,
        &runner_dir.join("tokens.json"),
    )?
    .with_jwt(bags))
}

fn exit_with(message: String) -> ! {
    eprintln!("{message}");
    std::process::exit(1)
}

#[allow(deprecated)] // routes the deprecated login-ticket mint for the legacy UI link
fn router(state: AppState) -> Router {
    // `POST /v1/sessions` answers to `session:create` as well as to the
    // administrative token, because that is what a connect ticket redeems into.
    // Everything else stays administrative.
    let scoped = Router::new()
        .route("/sessions", post(create_session))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_session_create,
        ));
    // `GET /v1/transcripts/{id}` answers to the administrative token or to a
    // `RIG_TRANSCRIPT_TOKENS` entry, and a transcript token answers nowhere else.
    let transcripts = Router::new()
        .route("/transcripts/{id}", get(get_transcript))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_transcript_read,
        ));
    let api = Router::new()
        .route("/sessions", get(list_sessions))
        .route("/sessions/by-name/{name}", get(get_by_name))
        .route("/sessions/{id}", get(get_session).delete(delete_session))
        .route("/sessions/{id}/suspend", post(suspend_session))
        .route("/sessions/{id}/resume", post(resume_session))
        .route("/sessions/{id}/stop", post(stop_session))
        .route("/sessions/{id}/export", post(export_session))
        .route(
            "/sessions/import",
            post(import_session).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/sessions/{id}/attach", get(attach_info))
        .route("/sessions/{id}/shell", get(shell_info))
        .route("/sessions/{id}/acp", post(acp_request))
        .route("/sessions/{id}/prompt", post(prompt_stream::prompt_session))
        .route("/sessions/{id}/token", post(mint_session_token))
        .route("/login-tickets", post(mint_login_ticket))
        .route("/connect-tickets", post(mint_connect_ticket))
        .route("/gc", post(run_gc))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer,
        ))
        .merge(
            Router::new()
                .route("/sessions/{id}/logs/ws", get(ws::logs_ws))
                .route("/sessions/{id}/attach/ws", get(ws::attach_ws))
                .route("/sessions/{id}/shell/ws", get(ws::shell_ws))
                .route("/sessions/{id}/tty/ws", get(ws::tty_ws))
                .route("/sessions/{id}/exec/ws", get(ws::exec_ws)),
        )
        // `/v1/tokens`: administrative, or a JWT acting on itself and its
        // descendants; checked in the handlers.
        .merge(token_routes::routes())
        // The ticket is the credential here, so this route sits outside the
        // bearer layer on purpose.
        .merge(
            Router::new()
                .route("/connect-tickets/redeem", post(redeem_connect_ticket))
                // The device code is the poller's credential; authorize is
                // public and bounded (`DeviceFlow::MAX_PENDING`).
                .route("/device/authorize", post(runner::authorize))
                .route("/device/token", post(runner::token))
                // Any durable token may bind a key to itself; the handler
                // checks the credential, because the bearer layer would also
                // admit tokens that cannot hold one.
                .route("/ssh-keys", post(runner::add_ssh_key))
                // `store:write` or administrative, checked in the handlers.
                .route("/store/missing", post(store_push::missing))
                .route(
                    "/images",
                    post(store_push::import).layer(axum::extract::DefaultBodyLimit::disable()),
                ),
        )
        .merge(scoped)
        .merge(transcripts);

    let web = web::routes(state.clone());
    let acp = acp_transport::acp_router(state.registry.clone(), state.tokens.clone()).layer(
        middleware::from_fn_with_state(state.clone(), acp_transport::acp_auth),
    );
    Router::new()
        .route("/healthz", get(healthz))
        .route("/.well-known/rig", get(runner::well_known))
        .route("/v1/agents/{agent}/{*route}", post(webhooks::webhook))
        .nest("/v1", api)
        .merge(session_data_routes(state.clone()))
        .merge(web)
        .with_state(state.clone())
        .merge(acp)
        // A request carrying the JWT a session was created with reseals that
        // session's copy of the token's bag.
        .layer(middleware::from_fn_with_state(
            state,
            token_routes::refresh_bags,
        ))
}

async fn healthz() -> impl IntoResponse {
    Json(json!({ "ok": true, "service": SERVICE, "version": runtime_version() }))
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
    let Some(token) = authenticate(&state, request.headers()) else {
        return reject::unauthorized();
    };
    if token.is_administrative() {
        return next.run(request).await;
    }
    // What `rig shell <session>` and `rig shell .` call, for a token that may
    // enter the session (`ws::may_enter`). One it may not enter reads as
    // missing, as on the ACP transport.
    match enter_route(request.method(), request.uri().path()) {
        Some(EnterRoute::List) if token.allows(scope::ACP) => next.run(request).await,
        Some(EnterRoute::Session(target)) if token.allows(scope::ACP) => {
            match state.registry.resolve(&target) {
                Ok(Some(session)) if ws::may_enter(&token, &session) => next.run(request).await,
                _ => not_found("session", &target),
            }
        }
        _ => reject::unauthorized(),
    }
}

/// An administrative route a token that may enter a session also reaches.
#[derive(Debug, PartialEq)]
enum EnterRoute {
    /// `GET /v1/sessions`, answered with the sessions the token may enter.
    List,
    /// A read, the shell info or a resume of one session (id or name).
    Session(String),
}

fn enter_route(method: &axum::http::Method, path: &str) -> Option<EnterRoute> {
    use axum::http::Method;
    let path = path.strip_prefix("/v1").unwrap_or(path);
    let rest = path.strip_prefix("/sessions")?;
    let segments: Vec<String> = rest
        .split('/')
        .skip(1)
        .map(|segment| {
            url::form_urlencoded::parse(format!("v={segment}").as_bytes())
                .next()
                .map(|(_, value)| value.into_owned())
                .unwrap_or_default()
        })
        .collect();
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    match (method, segments.as_slice()) {
        (&Method::GET, []) | (&Method::GET, [""]) => Some(EnterRoute::List),
        (&Method::GET, ["by-name", name]) => Some(EnterRoute::Session(name.to_string())),
        (&Method::GET, [id]) | (&Method::GET, [id, "shell"]) | (&Method::POST, [id, "resume"])
            if !id.is_empty() && *id != "by-name" && *id != "import" =>
        {
            Some(EnterRoute::Session(id.to_string()))
        }
        _ => None,
    }
}

/// `GET /v1/transcripts/{id}`: the administrative token, or one of
/// `RIG_TRANSCRIPT_TOKENS` compared in constant time. Session tokens and
/// tickets are refused here; a runner login counts only when it carries the
/// admin scope (`*`), as on every admin route.
///
/// The administrative token arrives as it does everywhere. A reader token is a
/// machine credential and counts only as `Authorization: Bearer`: one pasted
/// into the web settings (the token cookie) or a URL opens nothing.
async fn require_transcript_read(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let admin = authorized_admin(&state, request.headers());
    let reader = bearer_credential(request.headers()).is_some_and(|presented| {
        rig_runtime_core::transcripts::token_matches(&state.transcript_tokens, &presented)
    });
    if admin || reader {
        next.run(request).await
    } else {
        reject::unauthorized()
    }
}

/// The secret presented on this request: `Authorization: Bearer` or the token
/// cookie. Resolving it is [`authenticate`]'s job, not this function's.
pub(crate) fn presented_credential(headers: &HeaderMap) -> Option<String> {
    if let Some(bearer) = bearer_credential(headers) {
        return Some(bearer);
    }
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok())?;
    rig_runtime_core::web::read_cookie(Some(cookie), rig_runtime_core::web::TOKEN_COOKIE)
}

/// The `Authorization: Bearer` secret alone, without the cookie fallback.
pub(crate) fn bearer_credential(headers: &HeaderMap) -> Option<String> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())?;
    value
        .strip_prefix("Bearer ")
        .map(|bearer| bearer.trim().to_string())
}

/// The query-string keys a credential may arrive on. A WebSocket upgrade and a
/// browser navigation cannot set an `Authorization` header, so both take the
/// token in the URL; the list lives here so no surface guesses at it.
pub(crate) const CREDENTIAL_QUERY_KEYS: [&str; 2] = ["access_token", "token"];

/// Read a credential out of a raw query string.
pub(crate) fn query_credential(query: &str) -> Option<&str> {
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if CREDENTIAL_QUERY_KEYS.contains(&key) {
            return Some(value);
        }
    }
    None
}

/// Resolve the credential on this request through the one token store. Every
/// route authorizes by asking this for a [`Token`] and then checking scopes, so
/// there is no second place where a secret is compared.
pub(crate) fn authenticate(state: &AppState, headers: &HeaderMap) -> Option<Token> {
    state.tokens.validate(&presented_credential(headers)?)
}

/// The administrative credential, and only it. A session-bound token never
/// satisfies this, whatever scopes it was minted with.
/// Scopes a connect ticket redeems into. Enough to create sessions and drive
/// them from an editor; not enough to stop someone else's work or touch GC.
const CONNECT_SCOPES: [&str; 5] = [
    scope::SESSION_CREATE,
    scope::ACP,
    scope::CONTEXT,
    scope::GIT,
    scope::UPLOAD,
];

/// Lifetime of a redeemed connect token (30 days).
const CONNECT_TOKEN_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// `POST /v1/sessions` accepts the administrative token or one scoped to create
/// sessions. A session-bound token never creates sessions, whatever it holds.
async fn require_session_create(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let allowed = authenticate(&state, request.headers()).is_some_and(|token| {
        token.is_administrative()
            || (token.session_id.is_none() && token.allows(scope::SESSION_CREATE))
    });
    if allowed {
        next.run(request).await
    } else {
        reject::unauthorized()
    }
}

#[derive(Deserialize, Default)]
struct ConnectTicketBody {
    /// A session (id or name) to hand to the token the ticket redeems into:
    /// the session page's "Connect an editor" sends it, so the pinned
    /// `rig acp --session` reaches a session that token did not create.
    #[serde(default)]
    session: Option<String>,
}

/// `POST /v1/connect-tickets` — mint a one-time ticket an editor link carries.
///
/// A URL ends up in history and logs, so a ticket is the only credential that may
/// travel in one. Redeeming it yields a scoped token, never the administrative
/// secret. With `{ "session": … }` the token also reaches that session.
async fn mint_connect_ticket(State(state): State<AppState>, body: axum::body::Bytes) -> Response {
    // No body (what older pages and the CLI send) mints a plain ticket.
    let body: ConnectTicketBody = if body.iter().all(u8::is_ascii_whitespace) {
        ConnectTicketBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(err) => {
                return (StatusCode::BAD_REQUEST, format!("invalid body: {err}\n")).into_response()
            }
        }
    };
    let handed = match body.session.as_deref().filter(|s| !s.is_empty()) {
        Some(session) => match state.registry.resolve(session) {
            Ok(Some(record)) => Some(record.id),
            Ok(None) => return not_found("session", session),
            Err(err) => return internal(err),
        },
        None => None,
    };
    let mut spec = TokenSpec::ticket(&CONNECT_SCOPES, TokenStore::DEFAULT_TICKET_TTL_MS);
    // A ticket is never validated as a reusable token, so the session it
    // names is a note for the redeem, not a binding.
    spec.session_id = handed;
    let minted = state.tokens.mint(spec);
    (
        StatusCode::CREATED,
        Json(json!({
            "ticket": minted.token,
            "expiresAt": minted.record.expires_at,
            "scopes": CONNECT_SCOPES,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct RedeemTicketBody {
    ticket: String,
}

/// `POST /v1/connect-tickets/redeem` — trade a ticket for a scoped token. This
/// route has no bearer requirement: the ticket is the credential, it is good for
/// one use, and it expires.
async fn redeem_connect_ticket(
    State(state): State<AppState>,
    Json(body): Json<RedeemTicketBody>,
) -> Response {
    let Some(ticket) = state.tokens.redeem(&body.ticket) else {
        return (
            StatusCode::UNAUTHORIZED,
            "ticket is invalid or already used\n",
        )
            .into_response();
    };
    let scopes: Vec<&str> = CONNECT_SCOPES
        .into_iter()
        .filter(|scope| ticket.allows(scope))
        .collect();
    if scopes.len() != CONNECT_SCOPES.len() {
        return (StatusCode::UNAUTHORIZED, "ticket is not a connect ticket\n").into_response();
    }
    // Durable: an editor configured from a connect link keeps working across a
    // runtime restart.
    let minted = match state.tokens.mint_durable(
        TokenSpec {
            session_id: None,
            scopes: CONNECT_SCOPES.iter().map(|s| s.to_string()).collect(),
            ttl_ms: CONNECT_TOKEN_TTL_MS,
            one_time: false,
        },
        "editor connect link",
    ) {
        Ok(minted) => minted,
        Err(err) => return internal(err),
    };
    // A ticket from a session's page hands that session to the new token.
    if let (Some(session), Some(id)) = (&ticket.session_id, &minted.record.opaque_id) {
        if let Err(err) = state.registry.hand_to(session, id) {
            return internal(err);
        }
    }
    (
        StatusCode::CREATED,
        Json(json!({
            "token": minted.token,
            "scopes": minted.record.scopes,
            "expiresAt": minted.record.expires_at,
        })),
    )
        .into_response()
}

pub(crate) fn authorized_admin(state: &AppState, headers: &HeaderMap) -> bool {
    authenticate(state, headers).is_some_and(|token| token.is_administrative())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSessionBody {
    name: Option<String>,
    agent: String,
    backend: Option<String>,
    work: Option<SessionWork>,
    workdir: Option<serde_json::Value>,
    /// Guest path the workdir is bound onto. An editor sends its project
    /// directory so the agent's file paths resolve there.
    #[serde(default)]
    guest_workdir: Option<String>,
    env: Option<BTreeMap<String, String>>,
    /// Workspace directory a catalog agent builds from (`rig run` sends its
    /// project root). Ignored for image refs.
    #[serde(default)]
    workspace: Option<String>,
    /// `missing`, `always` or `never`; absent picks per ref.
    #[serde(default)]
    pull: Option<rig_core::registry::pull::PullPolicy>,
}

async fn create_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CreateSessionBody>,
) -> Response {
    // The layer already admitted the caller; a JWT also limits the agents and
    // brings its bag, and any non-administrative caller is recorded as the
    // session's creator (`Token::reaches_session`).
    let caller = authenticate(&state, &headers);
    if let Some(caller) = &caller {
        if !caller.admits_agent(&body.agent) {
            return (
                StatusCode::FORBIDDEN,
                Json(
                    json!({ "error": format!("this token cannot create {} sessions", body.agent) }),
                ),
            )
                .into_response();
        }
    }
    let bag = match caller.as_ref() {
        Some(caller) => match state.tokens.creation_bag(caller) {
            Ok(bag) => bag,
            Err(err) => return internal(err),
        },
        None => None,
    };
    let backend = body.backend.unwrap_or_else(|| "nix".to_string());
    let mut spec = SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name: body.name,
        agent: body.agent,
        backend,
        work: body.work,
        workdir: body.workdir.as_ref().and_then(parse_workdir_spec),
        guest_workdir: body.guest_workdir,
        env: body.env.unwrap_or_default(),
        workspace: body.workspace,
        pull: body.pull,
        home_seed: None,
        bag,
        creator_token: caller.as_ref().and_then(Token::creator_token),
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
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let include = params.get("include").map(String::as_str).unwrap_or("");
    // `require_bearer` let a non-administrative token through only to list
    // the sessions it may enter.
    let caller = authenticate(&state, &headers).filter(|token| !token.is_administrative());
    match state.registry.list() {
        Ok(sessions) => {
            let sessions: Vec<SessionRecord> = sessions
                .into_iter()
                .filter(|session| {
                    caller
                        .as_ref()
                        .is_none_or(|token| ws::may_enter(token, session))
                })
                .collect();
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

/// `GET /v1/transcripts/{id}` — the session's stored transcript with each
/// update's time, live or within `RIG_TRANSCRIPT_RETENTION_MS` of its delete.
/// `404` once the window has passed or for an id the runtime never had.
async fn get_transcript(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let registry = state.registry.clone();
    let lookup = id.clone();
    match tokio::task::spawn_blocking(move || registry.transcript(&lookup)).await {
        Ok(Ok(Some(transcript))) => Json(transcript).into_response(),
        Ok(Ok(None)) => not_found("transcript", &id),
        Ok(Err(err)) => internal(err),
        Err(err) => internal(RigError::new(format!("transcript task failed: {err}"))),
    }
}

/// `GET /v1/sessions/{id}/context` — the merged session context plus the
/// agent/backend/status/workdir/base metadata. Secret-looking context values are
/// redacted; no secret value ever leaves the host.
async fn session_context_route(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let session = match state.registry.resolve(&id) {
        Ok(Some(session)) => session,
        Ok(None) => return not_found("session", &id),
        Err(err) => return internal(err),
    };
    let Some(fs) = session.fs.as_ref() else {
        return (
            StatusCode::CONFLICT,
            format!("session {} has no filesystem\n", session.id),
        )
            .into_response();
    };
    let context =
        rig_runtime_core::session_context::read_session_context(std::path::Path::new(&fs.home_dir));
    Json(json!({
        "sessionId": session.id,
        "agent": session.agent,
        "backend": session.backend,
        "status": session.status.as_str(),
        "workdir": fs.workdir_host_path,
        "base": fs.root_store_path,
        "context": rig_runtime_core::session_context::redact_secrets(&context),
    }))
    .into_response()
}

/// `GET /v1/sessions/{id}/files[?root=1]` — the workdir tree, or the virtual
/// agent filesystem rooted at `/` when `root` is set. Loaded on demand: a large
/// repository must not bloat every session load.
#[derive(Deserialize, Default)]
struct FilesQuery {
    #[serde(default)]
    root: Option<String>,
}

async fn session_files_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<FilesQuery>,
) -> Response {
    let Some(fs) = session_fs(&state, &id) else {
        return not_found("session", &id);
    };
    let limit = rig_runtime_core::session_git::MAX_SESSION_PATHS;
    let root = query
        .root
        .as_deref()
        .is_some_and(|value| value == "1" || value == "true");
    let files = if root {
        tokio::task::spawn_blocking(move || {
            rig_runtime_core::session_files::root_files(
                std::path::Path::new(&fs.home_dir),
                std::path::Path::new(&fs.workdir_host_path),
                fs.guest_workdir(),
                limit,
            )
        })
        .await
    } else {
        let workdir = PathBuf::from(fs.workdir_host_path);
        tokio::task::spawn_blocking(move || {
            rig_runtime_core::session_git::workdir_files(&workdir, limit)
        })
        .await
    };
    match files {
        Ok(files) => {
            let truncated = files.len() >= limit;
            Json(json!({ "files": files, "truncated": truncated })).into_response()
        }
        Err(err) => internal(RigError::new(format!("file listing task failed: {err}"))),
    }
}

#[derive(Deserialize, Default)]
struct FileQuery {
    #[serde(default)]
    path: String,
}

/// Largest upload the runtime accepts. Sized for screenshots and logs; a
/// repository does not arrive one file at a time.
fn max_upload_bytes() -> usize {
    std::env::var("RIG_MAX_UPLOAD_BYTES")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(25 * 1024 * 1024)
}

/// `POST /v1/sessions/{id}/files?path=…` — write a file under `$HOME/uploads/`.
///
/// Uploads stay out of the workdir, so an editor attachment never becomes part of
/// a commit and never shows up in `git status`. The response carries the guest
/// path, which is what the agent should reference.
async fn session_upload_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<FileQuery>,
    body: axum::body::Bytes,
) -> Response {
    if query.path.trim().is_empty() {
        return bad_request("missing file path");
    }
    let Some(fs) = session_fs(&state, &id) else {
        return not_found("session", &id);
    };
    let limit = max_upload_bytes();
    if body.len() > limit {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("upload is {} bytes, the limit is {limit}\n", body.len()),
        )
            .into_response();
    }
    let path = query.path.clone();
    let home = PathBuf::from(&fs.home_dir);
    let bytes = body.to_vec();
    let written = tokio::task::spawn_blocking(move || {
        let (host, guest) = rig_runtime_core::session_files::upload_path(&home, &path)?;
        if let Some(parent) = host.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| RigError::new(format!("cannot create upload dir: {e}")))?;
        }
        std::fs::write(&host, &bytes)
            .map_err(|e| RigError::new(format!("cannot write upload: {e}")))?;
        Ok::<_, RigError>((guest, bytes.len()))
    })
    .await;
    match written {
        Ok(Ok((path, size))) => (
            StatusCode::CREATED,
            Json(json!({ "sessionId": id, "path": path, "size": size })),
        )
            .into_response(),
        Ok(Err(err)) => bad_request(&err.to_string()),
        Err(err) => internal(RigError::new(format!("upload task failed: {err}"))),
    }
}

/// `GET /v1/sessions/{id}/file?path=home/agent/...` — a text preview from the
/// virtual agent filesystem. Paths outside the home or workdir are rejected.
async fn session_file_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<FileQuery>,
) -> Response {
    let Some(fs) = session_fs(&state, &id) else {
        return not_found("session", &id);
    };
    if query.path.trim().is_empty() {
        return bad_request("missing file path");
    }
    match tokio::task::spawn_blocking(move || {
        rig_runtime_core::session_files::read_file(
            std::path::Path::new(&fs.home_dir),
            std::path::Path::new(&fs.workdir_host_path),
            fs.guest_workdir(),
            &query.path,
        )
    })
    .await
    {
        Ok(Ok(preview)) => Json(preview).into_response(),
        Ok(Err(err)) => bad_request(&err.to_string()),
        Err(err) => internal(RigError::new(format!("file read task failed: {err}"))),
    }
}

/// `GET /v1/sessions/{id}/git/status` — porcelain status over the workdir.
async fn session_git_status_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    let Some(workdir) = session_workdir(&state, &id) else {
        return not_found("session", &id);
    };
    match tokio::task::spawn_blocking(move || rig_runtime_core::session_git::git_status(&workdir))
        .await
    {
        Ok(Ok(status)) => Json(status).into_response(),
        Ok(Err(err)) => internal(err),
        Err(err) => internal(RigError::new(format!("git status task failed: {err}"))),
    }
}

#[derive(Deserialize)]
struct GitDiffQuery {
    path: Option<String>,
}

/// `GET /v1/sessions/{id}/git/diff?path=` — working tree vs `HEAD`, untracked
/// files listed.
async fn session_git_diff_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    axum::extract::Query(query): axum::extract::Query<GitDiffQuery>,
) -> Response {
    let Some(workdir) = session_workdir(&state, &id) else {
        return not_found("session", &id);
    };
    let path = query.path.filter(|path| !path.trim().is_empty());
    match tokio::task::spawn_blocking(move || {
        rig_runtime_core::session_git::git_diff(&workdir, path.as_deref())
    })
    .await
    {
        Ok(Ok(diff)) => Json(diff).into_response(),
        Ok(Err(err)) => internal(err),
        Err(err) => internal(RigError::new(format!("git diff task failed: {err}"))),
    }
}

fn session_workdir(state: &AppState, id: &str) -> Option<PathBuf> {
    state
        .registry
        .resolve(id)
        .ok()
        .flatten()
        .and_then(|session| session.fs)
        .map(|fs| PathBuf::from(fs.workdir_host_path))
}

fn session_fs(state: &AppState, id: &str) -> Option<rig_runtime_core::session_fs::SessionFs> {
    state
        .registry
        .resolve(id)
        .ok()
        .flatten()
        .and_then(|session| session.fs)
}

/// Auth for the session data routes: either the global bearer/cookie, or a
/// session-scoped token that carries `context`, `git`, or `acp` and matches the
/// requested session.
async fn session_data_auth(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let id = request
        .uri()
        .path()
        .strip_prefix("/v1/sessions/")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or("")
        .to_string();
    if id.is_empty() {
        return reject::unauthorized();
    }
    // Header/cookie first, then the query fallback the direct-mode embed uses.
    let presented = query_credential(request.uri().query().unwrap_or("")).map(str::to_string);
    let token = match authenticate(&state, request.headers()) {
        Some(token) => Some(token),
        None => presented.and_then(|raw| state.tokens.validate(&raw)),
    };
    let Some(token) = token else {
        return reject::unauthorized();
    };
    // Reading needs a read scope; writing an upload needs its own, so a token
    // handed to a file viewer cannot deposit files.
    let required: &[&str] = if request.method() == axum::http::Method::POST {
        &[scope::UPLOAD]
    } else {
        &[scope::CONTEXT, scope::GIT, scope::ACP]
    };
    if !token.allows_any(required) {
        return reject::unauthorized();
    }
    // The path names a session by id or name; a token reaches the session it
    // is bound to or the ones it created (`Token::reaches_session`).
    if !token.is_administrative() {
        let reached = state
            .registry
            .resolve(&id)
            .ok()
            .flatten()
            .is_some_and(|session| token.reaches_session(&session));
        if !reached {
            return reject::unauthorized();
        }
    }
    next.run(request).await
}

/// The token-scoped session data routes: mounted outside the global bearer
/// layer and authorized per request by [`session_data_auth`].
fn session_data_routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/v1/sessions/{id}/context", get(session_context_route))
        .route(
            "/v1/sessions/{id}/files",
            get(session_files_route)
                .post(session_upload_route)
                // The default 2 MiB body limit is smaller than a screenshot.
                .layer(axum::extract::DefaultBodyLimit::max(max_upload_bytes())),
        )
        .route("/v1/sessions/{id}/file", get(session_file_route))
        .route(
            "/v1/sessions/{id}/git/status",
            get(session_git_status_route),
        )
        .route("/v1/sessions/{id}/git/diff", get(session_git_diff_route))
        .route_layer(middleware::from_fn_with_state(state, session_data_auth))
        // The direct-mode embed runs on another origin and fetches these
        // routes with a session token straight from the browser, so answer the
        // preflight before auth and stamp the allow headers on every response.
        .layer(middleware::from_fn(cors_any_origin))
}

/// Permissive CORS for the token-scoped session data routes.
///
/// These routes are authenticated by a per-session bearer token, so a wildcard
/// origin cannot leak another tenant's data. The chat element lives on a host
/// page (e.g. `localhost:8081`) and reads the runtime (e.g. `127.0.0.1:7443`)
/// cross-origin; without this the browser blocks the `Authorization` preflight.
async fn cors_any_origin(request: axum::extract::Request, next: Next) -> Response {
    use axum::http::Method;
    if request.method() == Method::OPTIONS {
        let mut response = StatusCode::NO_CONTENT.into_response();
        apply_cors_headers(response.headers_mut());
        return response;
    }
    let mut response = next.run(request).await;
    apply_cors_headers(response.headers_mut());
    response
}

fn apply_cors_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        axum::http::HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        axum::http::HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        axum::http::HeaderValue::from_static("authorization, content-type"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        axum::http::HeaderValue::from_static("86400"),
    );
}

async fn delete_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let resolved = state.registry.resolve(&id).ok().flatten();
    match state.registry.delete(&id).await {
        Ok(true) => {
            if let Some(session) = resolved {
                state.tokens.revoke_session(&session.id);
            }
            StatusCode::NO_CONTENT.into_response()
        }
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
        Ok(record) => {
            // A stopped session is over: its tokens must not outlive it.
            state.tokens.revoke_session(&record.id);
            Json(record).into_response()
        }
        Err(err) => bad_request_or_not_found(err),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ExportBody {
    /// Snapshot without waiting for the running turn.
    #[serde(default)]
    now: bool,
}

/// `POST /v1/sessions/{id}/export` — the session's overlay as a plain parts
/// stream (`application/x-tar`). Administrative only: it carries the
/// session's secrets, which the CLI encrypts before anything touches disk.
async fn export_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let body: ExportBody = if body.is_empty() {
        ExportBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response()
            }
        }
    };
    let export = match state.registry.export_overlay(&id, body.now).await {
        Ok(export) => export,
        Err(err) => return bad_request_or_not_found(err),
    };
    let file = match tokio::fs::File::open(&export.path).await {
        Ok(file) => file,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("cannot read the overlay: {e}") })),
            )
                .into_response()
        }
    };
    let length = file.metadata().await.map(|m| m.len()).ok();
    // The export (and its snapshot directory) lives as long as the stream.
    let stream = futures_util::stream::unfold((file, export), |(mut file, export)| async move {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 256 * 1024];
        match file.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((
                    Ok::<_, std::io::Error>(axum::body::Bytes::from(buf)),
                    (file, export),
                ))
            }
            Err(e) => Some((Err(e), (file, export))),
        }
    });
    let mut response = Response::new(axum::body::Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/x-tar"),
    );
    if let Some(length) = length {
        headers.insert(axum::http::header::CONTENT_LENGTH, length.into());
    }
    response
}

/// The media type of a sealed overlay file, as `rig session export` writes it.
const SEALED_OVERLAY_MEDIA_TYPE: &str = "application/vnd.oci.image.layout.v1+tar";

#[derive(Deserialize, Default)]
struct ImportQuery {
    name: Option<String>,
    backend: Option<String>,
}

/// `POST /v1/sessions/import` — start a new session from a plain overlay parts
/// stream: the inverse of `export`. Administrative only, because the parts
/// carry the session's env. The body is spooled to the data volume, then the
/// fork answers `201` with the `creating` record and settles in the background.
async fn import_session(
    State(state): State<AppState>,
    Query(query): Query<ImportQuery>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Response {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let spool = match state.registry.import_spool() {
        Ok(path) => path,
        Err(err) => return internal(err),
    };
    let written = async {
        let mut file = tokio::fs::File::create(&spool).await?;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            file.write_all(&chunk.map_err(std::io::Error::other)?)
                .await?;
        }
        file.flush().await
    }
    .await;
    if let Err(e) = written {
        let _ = tokio::fs::remove_file(&spool).await;
        return (
            StatusCode::BAD_REQUEST,
            format!("the overlay upload broke: {e}\n"),
        )
            .into_response();
    }
    // Per-session env the caller adds on top of the overlay's, in the same
    // JSON-object header shape trigger ingress uses.
    let env: BTreeMap<String, String> = headers
        .get("x-rig-session-env")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default();
    let options = rig_runtime_core::session_overlay::ForkOptions {
        name: query.name.filter(|n| !n.is_empty()),
        env,
        backend: query.backend.filter(|b| !b.is_empty()),
    };
    // A sealed overlay (`--to @this-runner`) is opened with the runner's own
    // key; plain parts come from a CLI that already decrypted them.
    let sealed = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with(SEALED_OVERLAY_MEDIA_TYPE));
    let parts = if sealed {
        let registry = state.registry.clone();
        let from = spool.clone();
        let opened = tokio::task::spawn_blocking(move || {
            let to = registry.import_spool()?;
            let identity = registry.identity().age_identity()?;
            let file = std::fs::File::create(&to)
                .map_err(|e| RigError::new(format!("cannot write {}: {e}", to.display())))?;
            let result = rig_core::oci::overlay::unseal(&from, &[identity], file);
            if result.is_err() {
                let _ = std::fs::remove_file(&to);
            }
            result.map(|_| to)
        })
        .await
        .map_err(|e| RigError::new(format!("the decryption task failed: {e}")))
        .and_then(|r| r);
        let _ = tokio::fs::remove_file(&spool).await;
        match opened {
            Ok(path) => path,
            Err(err) => return bad_request_or_not_found(err),
        }
    } else {
        spool
    };
    let forked = state.registry.fork_overlay(parts.clone(), options).await;
    let _ = tokio::fs::remove_file(&parts).await;
    match forked {
        Ok(record) => (StatusCode::CREATED, Json(record)).into_response(),
        Err(err) => bad_request_or_not_found(err),
    }
}

/// Request body for minting a session token. Both fields are optional; the
/// scopes default to the ACP transport scope and the TTL to the recommended
/// five minutes (clamped to one hour).
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MintTokenBody {
    scopes: Option<Vec<String>>,
    ttl_ms: Option<i64>,
}

/// `POST /v1/sessions/{id}/token` — bearer-authenticated mint of a short-lived,
/// session-scoped opaque token. The token is reusable until it expires and can
/// authorize any transport; revoking the session drops it.
async fn mint_session_token(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let body: MintTokenBody = if body.is_empty() {
        MintTokenBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) => {
                return (StatusCode::BAD_REQUEST, "invalid JSON body\n").into_response();
            }
        }
    };
    let session = match state.registry.resolve(&id) {
        Ok(Some(session)) => session,
        Ok(None) => return not_found("session", &id),
        Err(err) => return internal(err),
    };
    let scopes: Vec<String> = body
        .scopes
        .filter(|scopes| !scopes.is_empty())
        .unwrap_or_else(|| {
            vec![
                scope::ACP.to_string(),
                scope::CONTEXT.to_string(),
                scope::GIT.to_string(),
            ]
        });
    // The wildcard belongs to the administrative token that configuration
    // supplies. A caller cannot mint their way into it.
    if scopes.iter().any(|scope| scope == scope::ALL) {
        return (
            StatusCode::BAD_REQUEST,
            format!("the {} scope cannot be minted\n", scope::ALL),
        )
            .into_response();
    }
    let ttl_ms = body
        .ttl_ms
        .unwrap_or(state.tokens.default_ttl_ms())
        .clamp(1_000, TokenStore::MAX_SESSION_TTL_MS);
    let minted = state.tokens.mint(TokenSpec::session(
        &session.id,
        &scope_refs(&scopes),
        ttl_ms,
    ));
    (
        StatusCode::CREATED,
        Json(json!({
            "token": minted.token,
            "sessionId": minted.record.session_id,
            "scopes": minted.record.scopes,
            "expiresAt": minted.record.expires_at,
        })),
    )
        .into_response()
}

/// Borrow a `Vec<String>` of scopes as `&[&str]` for [`TokenSpec`]. Minting from
/// names is the common case; the endpoint takes them from a request body.
fn scope_refs(scopes: &[String]) -> Vec<&str> {
    scopes.iter().map(String::as_str).collect()
}

/// `POST /v1/login-tickets` — bearer-authenticated mint of a strictly one-time
/// login ticket for the built-in web UI. The CLI puts it in a session link.
///
/// Deprecated for removal. It exists only for the legacy one-time login flow:
/// the `rig` CLI (`rig session create` → `RuntimeClient::create_login_ticket`)
/// prints it as `?login=<ticket>`, and the hosted web UI redeems it into the
/// `rig-runtime-token` cookie. Remove this endpoint (and the client method) when
/// those callers move to session tokens.
#[deprecated(note = "legacy one-time login link; use a session token instead")]
async fn mint_login_ticket(State(state): State<AppState>) -> Response {
    let minted = state.tokens.mint(TokenSpec::ticket(
        &[scope::WEB],
        TokenStore::DEFAULT_TICKET_TTL_MS,
    ));
    (StatusCode::CREATED, Json(json!({ "token": minted.token }))).into_response()
}

fn socket_info(session: &SessionRecord, websocket_path: String, note: Option<String>) -> Response {
    socket_info_with(session, websocket_path, note, None)
}

/// `tty`: the harness terminal's socket, when the agent declares one.
fn socket_info_with(
    session: &SessionRecord,
    websocket_path: String,
    note: Option<String>,
    tty: Option<String>,
) -> Response {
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
        "tty": tty,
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
            let tty = session
                .fs
                .as_ref()
                .and_then(|fs| rig_runtime_core::tty::read_tty(std::path::Path::new(&fs.home_dir)))
                .map(|_| format!("/v1/sessions/{}/tty/ws", session.id));
            socket_info_with(&session, path, note, tty)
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
                        None,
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

fn bad_request(message: &str) -> Response {
    (StatusCode::BAD_REQUEST, format!("{message}\n")).into_response()
}

fn bad_request_or_not_found(err: rig_core::core::error::RigError) -> Response {
    if err.message.contains("not found") {
        (StatusCode::NOT_FOUND, format!("{}\n", err.message)).into_response()
    } else {
        (StatusCode::BAD_REQUEST, format!("{}\n", err.message)).into_response()
    }
}

pub(crate) fn internal(err: rig_core::core::error::RigError) -> Response {
    tracing::error!("{err}");
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")).into_response()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use rig_runtime_core::sessions::LifecycleDefaults;
    use tower::ServiceExt;

    pub(crate) fn test_state(dir: &std::path::Path) -> AppState {
        let registry = SessionRegistry::new(
            dir,
            dir,
            LifecycleDefaults {
                idle_timeout_ms: 0,
                recycle_after_ms: 0,
            },
        )
        .expect("registry");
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

    fn seed_session(state: &AppState) -> String {
        seed_session_as(state, "repo.slopkit.dev/deepwriter:latest", None)
    }

    fn seed_session_as(state: &AppState, agent: &str, name: Option<&str>) -> String {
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
        };
        state.registry.begin_create(&mut spec).expect("create").id
    }

    async fn call(state: AppState, request: Request<Body>) -> (StatusCode, serde_json::Value) {
        let response = router(state).oneshot(request).await.expect("router");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let value = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        (status, value)
    }

    fn post(uri: &str, bearer: Option<&str>, body: &str) -> Request<Body> {
        let mut builder = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(bearer) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        builder.body(Body::from(body.to_string())).expect("request")
    }

    fn get(uri: &str, bearer: Option<&str>) -> Request<Body> {
        let mut builder = Request::builder().method("GET").uri(uri);
        if let Some(bearer) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        builder.body(Body::empty()).expect("request")
    }

    fn delete(uri: &str, bearer: Option<&str>) -> Request<Body> {
        let mut builder = Request::builder().method("DELETE").uri(uri);
        if let Some(bearer) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        builder.body(Body::empty()).expect("request")
    }

    /// The one `RIG_TRANSCRIPT_TOKENS` entry `test_state` configures.
    const READER_TOKEN: &str = "transcript-reader-0123456789abcdef";

    /// The agent mem's reader sees in a transcript.
    const MEM_AGENT: &str = "agency-developer";

    /// Frames slopkit/mem's reader is tested with (`crates/mem-core/tests/steps.rs`).
    fn mem_frames() -> Vec<(&'static str, serde_json::Value)> {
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

    fn seed_frames(dir: &std::path::Path, id: &str) {
        let store = rig_runtime_core::store::SessionStore::open(dir).expect("store");
        for (at, update) in mem_frames() {
            store
                .append_session_update(id, at, &update)
                .expect("append");
        }
    }

    /// mem parses `at` with `chrono::DateTime::parse_from_rfc3339`; rig writes
    /// `YYYY-MM-DDTHH:MM:SS.mmmZ`.
    fn is_millis_rfc3339(value: &serde_json::Value) -> bool {
        let Some(s) = value.as_str() else {
            return false;
        };
        chrono::DateTime::parse_from_rfc3339(s).is_ok()
            && s.len() == "2026-12-09T09:00:01.000Z".len()
            && s.as_bytes()[19] == b'.'
            && s.ends_with('Z')
    }

    #[tokio::test]
    async fn a_deleted_session_is_gone_from_every_lookup_while_its_transcript_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        state
            .registry
            .set_transcript_retention(std::time::Duration::from_secs(3600));
        let id = seed_session(&state);
        let name = state.registry.get(&id).unwrap().unwrap().name.unwrap();
        let store = rig_runtime_core::store::SessionStore::open(dir.path()).expect("store");
        store
            .append_session_update(
                &id,
                "2026-12-09T09:00:01.000Z",
                &json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "go"}}),
            )
            .unwrap();

        let response = router(state.clone())
            .oneshot(delete(&format!("/v1/sessions/{id}"), Some("global-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/by-name/{name}"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, body) = call(
            state.clone(),
            get("/v1/sessions?include=all", Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sessions"], json!([]));
        let response = router(state)
            .oneshot(delete(&format!("/v1/sessions/{id}"), Some("global-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            store.session_updates(&id).unwrap().len(),
            1,
            "the transcript outlives the session"
        );
    }

    #[tokio::test]
    async fn the_transcript_route_serves_what_mem_evaluate_reads() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        state
            .registry
            .set_transcript_retention(std::time::Duration::from_secs(3600));
        let id = seed_session_as(&state, MEM_AGENT, Some("agency-1-2-developer"));
        seed_frames(dir.path(), &id);

        let (status, live) = call(
            state.clone(),
            get(&format!("/v1/transcripts/{id}"), Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let keys: std::collections::BTreeSet<&str> = live
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "agent",
                "createdAt",
                "deletedAt",
                "name",
                "sessionId",
                "status",
                "updates"
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(live["sessionId"], json!(id));
        assert_eq!(live["name"], json!("agency-1-2-developer"));
        assert_eq!(live["agent"], json!("agency-developer"));
        assert_eq!(live["status"], json!("creating"));
        assert!(
            is_millis_rfc3339(&live["createdAt"]),
            "{}",
            live["createdAt"]
        );
        assert_eq!(live["deletedAt"], serde_json::Value::Null);
        let expected: Vec<serde_json::Value> = mem_frames()
            .into_iter()
            .map(|(at, update)| json!({"at": at, "update": update}))
            .collect();
        assert_eq!(
            live["updates"],
            json!(expected),
            "frames unchanged, in append order"
        );
        assert!(live["updates"]
            .as_array()
            .unwrap()
            .iter()
            .all(|u| is_millis_rfc3339(&u["at"])));

        let response = router(state.clone())
            .oneshot(delete(&format!("/v1/sessions/{id}"), Some("global-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let (status, kept) = call(
            state,
            get(&format!("/v1/transcripts/{id}"), Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(kept["sessionId"], json!(id));
        assert_eq!(kept["name"], json!("agency-1-2-developer"));
        assert_eq!(
            kept["status"],
            json!("stopped"),
            "mem: the session has ended"
        );
        assert!(
            is_millis_rfc3339(&kept["deletedAt"]),
            "{}",
            kept["deletedAt"]
        );
        assert_eq!(kept["createdAt"], live["createdAt"]);
        assert_eq!(kept["updates"], live["updates"]);
    }

    #[tokio::test]
    async fn the_transcript_route_answers_404_for_unknown_and_purged_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call(
            state.clone(),
            get("/v1/transcripts/never-was", Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        state
            .registry
            .set_transcript_retention(std::time::Duration::from_secs(3600));
        let id = seed_session_as(&state, MEM_AGENT, Some("short-lived"));
        seed_frames(dir.path(), &id);
        let response = router(state.clone())
            .oneshot(delete(&format!("/v1/sessions/{id}"), Some("global-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        // The window closes: with retention back at 0 the next pass purges it.
        state
            .registry
            .set_transcript_retention(std::time::Duration::ZERO);
        let (status, report) = call(state.clone(), post("/v1/gc", Some("global-token"), "")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(report["transcripts"], json!(1));

        let (status, _) = call(
            state,
            get(&format!("/v1/transcripts/{id}"), Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_transcript_route_takes_a_reader_token_or_the_admin_token_only() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session_as(&state, MEM_AGENT, Some("guarded"));
        let uri = format!("/v1/transcripts/{id}");

        let (status, _) = call(state.clone(), get(&uri, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(
            state.clone(),
            get(&uri, Some("transcript-reader-0123456789abcdeX")),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // A session token is not a reader, whatever it was minted with.
        let minted = state.tokens.mint(TokenSpec::session(
            &id,
            &[scope::ACP, scope::CONTEXT, scope::GIT],
            60_000,
        ));
        let (status, _) = call(state.clone(), get(&uri, Some(&minted.token))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, _) = call(state.clone(), get(&uri, Some(READER_TOKEN))).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(state, get(&uri, Some("global-token"))).await;
        assert_eq!(status, StatusCode::OK);
    }

    /// A GET carrying `token` in the web UI's token cookie, as a browser would.
    fn get_with_cookie(uri: &str, token: &str) -> Request<Body> {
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

    #[tokio::test]
    async fn a_reader_token_counts_only_as_a_bearer_on_the_transcript_route() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session_as(&state, MEM_AGENT, Some("bearer-only"));
        let uri = format!("/v1/transcripts/{id}");

        let (status, _) = call(state.clone(), get_with_cookie(&uri, READER_TOKEN)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "the token cookie");
        for key in CREDENTIAL_QUERY_KEYS {
            let (status, _) = call(
                state.clone(),
                get(&format!("{uri}?{key}={READER_TOKEN}"), None),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "?{key}=");
        }

        // The administrative token keeps every path it had: the cookie too.
        let (status, _) = call(state.clone(), get_with_cookie(&uri, "global-token")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(state, get(&uri, Some(READER_TOKEN))).await;
        assert_eq!(status, StatusCode::OK);
    }

    /// The status a real HTTP/1.1 server answers a WebSocket handshake on `uri`
    /// with. `oneshot` cannot test these routes: without hyper's upgrade hook
    /// the extractor refuses (426) before the handler's own auth runs.
    async fn ws_handshake_status(state: AppState, uri: &str, bearer: Option<&str>) -> u16 {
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

    #[tokio::test]
    async fn a_reader_token_opens_no_surface_that_checks_its_own_credential() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session_as(&state, MEM_AGENT, Some("self-checked"));
        let upgrade = |uri: &str, bearer: Option<&str>| {
            let mut request = get(uri, bearer);
            let headers = request.headers_mut();
            headers.insert(header::CONNECTION, "Upgrade".parse().unwrap());
            headers.insert(header::UPGRADE, "websocket".parse().unwrap());
            headers.insert(header::SEC_WEBSOCKET_VERSION, "13".parse().unwrap());
            headers.insert(
                header::SEC_WEBSOCKET_KEY,
                "dGhlIHNhbXBsZSBub25jZQ==".parse().unwrap(),
            );
            request
        };

        // WebSocket routes, over a real loopback connection. The admin token is
        // the control: the same handshake reaches the upgrade.
        let logs = format!("/v1/sessions/{id}/logs/ws");
        assert_eq!(
            ws_handshake_status(
                state.clone(),
                &format!("{logs}?access_token={READER_TOKEN}"),
                None
            )
            .await,
            401
        );
        assert_eq!(
            ws_handshake_status(state.clone(), &logs, Some(READER_TOKEN)).await,
            401
        );
        assert_eq!(
            ws_handshake_status(state.clone(), &logs, Some("global-token")).await,
            101
        );

        // `/v1/acp` (`acp_auth`): its HTTP path, its query token, its subprotocol.
        let mut subprotocol = upgrade("/v1/acp", None);
        subprotocol.headers_mut().insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            format!("rig.acp.token.{READER_TOKEN}").parse().unwrap(),
        );
        let refused = vec![
            post(
                "/v1/acp",
                Some(READER_TOKEN),
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}"#,
            ),
            upgrade(&format!("/v1/acp?access_token={READER_TOKEN}"), None),
            upgrade("/v1/acp", Some(READER_TOKEN)),
            subprotocol,
            // `store_push` checks in the handler.
            post("/v1/store/missing", Some(READER_TOKEN), r#"{"paths":[]}"#),
            // A web page that refuses outright without an administrative cookie.
            get_with_cookie("/device", READER_TOKEN),
        ];
        for request in refused {
            let label = format!("{} {}", request.method(), request.uri());
            let (status, _) = call(state.clone(), request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{label}");
        }

        // A web page that renders for anyone shows the cookie as not signed in.
        let (status, page) = call_raw(state.clone(), get_with_cookie("/", READER_TOKEN)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Token is invalid."), "{page}");
        let (_, admin_page) = call_raw(state, get_with_cookie("/", "global-token")).await;
        assert!(admin_page.contains("Token saved."));
    }

    #[tokio::test]
    async fn a_reader_token_opens_no_other_route() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let requests = vec![
            get("/v1/sessions", Some(READER_TOKEN)),
            get(&format!("/v1/sessions/{id}"), Some(READER_TOKEN)),
            get(&format!("/v1/sessions/{id}/context"), Some(READER_TOKEN)),
            get(
                &format!("/v1/sessions/{id}/context?access_token={READER_TOKEN}"),
                None,
            ),
            get(&format!("/v1/sessions/{id}/files"), Some(READER_TOKEN)),
            post(
                &format!("/v1/sessions/{id}/acp"),
                Some(READER_TOKEN),
                r#"{"jsonrpc":"2.0","id":1,"method":"session/load"}"#,
            ),
            post("/v1/sessions", Some(READER_TOKEN), r#"{"agent":"echo"}"#),
            post("/v1/gc", Some(READER_TOKEN), ""),
            post("/v1/connect-tickets", Some(READER_TOKEN), ""),
            post(&format!("/v1/sessions/{id}/token"), Some(READER_TOKEN), ""),
            delete(&format!("/v1/sessions/{id}"), Some(READER_TOKEN)),
        ];
        for request in requests {
            let label = format!("{} {}", request.method(), request.uri());
            let (status, _) = call(state.clone(), request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{label}");
        }
        assert!(
            state.registry.get(&id).unwrap().is_some(),
            "the refused DELETE deleted nothing"
        );
    }

    #[tokio::test]
    async fn reading_a_transcript_never_wakes_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session_as(&state, MEM_AGENT, Some("parked"));
        let store = rig_runtime_core::store::SessionStore::open(dir.path()).expect("store");
        let mut record = store.get(&id).unwrap().unwrap();
        record.status = SessionStatus::Archived;
        record.archived_at = Some("2026-12-01T00:00:00.000Z".into());
        record.last_active_at = Some("2026-11-30T00:00:00.000Z".into());
        store.upsert(&record).unwrap();

        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/transcripts/{id}"), Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], json!("archived"));

        let after = state.registry.get(&id).unwrap().unwrap();
        assert_eq!(after.status, SessionStatus::Archived);
        assert_eq!(
            after.archived_at.as_deref(),
            Some("2026-12-01T00:00:00.000Z")
        );
        assert_eq!(
            after.last_active_at.as_deref(),
            Some("2026-11-30T00:00:00.000Z")
        );
    }

    /// Seed a session and attach a filesystem (home + workdir) directly to the
    /// store, so the data routes have something to read without a backend.
    fn seed_session_with_fs(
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

    #[tokio::test]
    async fn the_runner_names_itself_at_the_well_known_path() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call(state.clone(), get("/.well-known/rig", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["v"], "rig1");
        let did = body["did"].as_str().unwrap();
        assert!(did.starts_with("did:key:z6Mk"));
        assert_eq!(
            rig_core::runner::did_ssh_public_key(did).unwrap(),
            body["sshPublicKey"].as_str().unwrap()
        );
        // The same key across restarts of the same data directory.
        let again = test_state(dir.path());
        let (_, body) = call(again, get("/.well-known/rig", None)).await;
        assert_eq!(body["did"].as_str().unwrap(), did);
    }

    #[tokio::test]
    async fn the_store_answers_what_it_lacks_to_store_writers_only() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let have = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-have";
        let lack = "/nix/store/zyxwvsrqpnmlkjihgfdcba9876543210-lack";
        std::fs::create_dir_all(rig_core::registry::local_images::realized_store_path(
            &dir.path().join("store"),
            have,
        ))
        .unwrap();
        let body = serde_json::json!({ "paths": [have, lack] }).to_string();
        let session = state
            .tokens
            .mint(TokenSpec::session("s1", &[scope::STORE_WRITE], 60_000));
        let (status, _) = call(
            state.clone(),
            post("/v1/store/missing", Some(&session.token), &body),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "a session-bound token pushes nothing"
        );
        let writer = state.tokens.mint(TokenSpec {
            session_id: None,
            scopes: vec![scope::STORE_WRITE.into()],
            ttl_ms: 60_000,
            one_time: false,
        });
        let (status, answer) = call(
            state.clone(),
            post("/v1/store/missing", Some(&writer.token), &body),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answer["missing"], serde_json::json!([lack]));
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/store/missing",
                Some("global-token"),
                r#"{"paths":["/nix/store/../../etc/passwd"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(state, post("/v1/images", Some(&session.token), "")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn only_a_durable_token_binds_an_ssh_key_to_itself() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExample me@laptop";
        let body = serde_json::json!({ "key": key, "label": "laptop" }).to_string();
        let durable = state
            .tokens
            .mint_durable(TokenSpec::session("s1", &[scope::ACP], 0), "rig on laptop")
            .unwrap();
        let session = state
            .tokens
            .mint(TokenSpec::session("s1", &[scope::ACP], 60_000));

        let (status, _) = call(state.clone(), post("/v1/ssh-keys", None, &body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(
            state.clone(),
            post("/v1/ssh-keys", Some(&session.token), &body),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call(
            state.clone(),
            post("/v1/ssh-keys", Some(&durable.token), r#"{"key":"hello"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(
            state.clone(),
            post("/v1/ssh-keys", Some(&durable.token), &body),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let token = state.tokens.ssh_key_token(key).unwrap();
        assert_eq!(token.session_id.as_deref(), Some("s1"));
        assert_eq!(token.scopes, vec![scope::ACP.to_string()]);
    }

    #[tokio::test]
    async fn a_device_login_yields_a_durable_token_once_an_administrator_approves() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, started) = call(
            state.clone(),
            post(
                "/v1/device/authorize",
                None,
                r#"{"client":"rig on laptop"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let device_code = started["deviceCode"].as_str().unwrap().to_string();
        let user_code = started["userCode"].as_str().unwrap().to_string();
        assert!(started["verificationUri"]
            .as_str()
            .unwrap()
            .ends_with("/device"));
        let poll = format!(r#"{{"deviceCode":"{device_code}"}}"#);
        let (status, pending) = call(state.clone(), post("/v1/device/token", None, &poll)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(pending["error"], "authorization_pending");

        // Without the administrative cookie nothing is approved.
        let form = format!("code={user_code}&decision=approve");
        let approve = |cookie: Option<&str>, origin: &str| {
            let mut builder = Request::builder()
                .method("POST")
                .uri("/device")
                .header(header::HOST, "rig.test")
                .header(header::ORIGIN, origin)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            if let Some(cookie) = cookie {
                builder = builder.header(header::COOKIE, cookie);
            }
            builder.body(Body::from(form.clone())).unwrap()
        };
        let response = router(state.clone())
            .oneshot(approve(None, "https://rig.test"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let cookie = format!("{}=global-token", rig_runtime_core::web::TOKEN_COOKIE);
        let response = router(state.clone())
            .oneshot(approve(Some(&cookie), "https://evil.example"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = router(state.clone())
            .oneshot(approve(Some(&cookie), "https://rig.test"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let (status, granted) = call(state.clone(), post("/v1/device/token", None, &poll)).await;
        assert_eq!(status, StatusCode::OK, "{granted}");
        let token = granted["token"].as_str().unwrap().to_string();
        assert_eq!(
            granted["runner"]["did"],
            call(state.clone(), get("/.well-known/rig", None)).await.1["did"]
        );
        let (status, _) = call(state.clone(), get("/v1/sessions", Some(&token))).await;
        assert_eq!(status, StatusCode::OK);
        // One use of the device code.
        let (_, again) = call(state.clone(), post("/v1/device/token", None, &poll)).await;
        assert_eq!(again["error"], "expired_token");

        // It survives a restart, and revoking it ends it.
        let restarted = test_state(dir.path());
        let (status, _) = call(restarted.clone(), get("/v1/sessions", Some(&token))).await;
        assert_eq!(status, StatusCode::OK);
        let (_, listed) = call(restarted.clone(), get("/v1/tokens", Some("global-token"))).await;
        assert_eq!(listed["tokens"][0]["label"], "rig on laptop");
        let id = listed["tokens"][0]["id"].as_str().unwrap();
        let response = router(restarted.clone())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/v1/tokens/{id}"))
                    .header(header::AUTHORIZATION, "Bearer global-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let (status, _) = call(restarted, get("/v1/sessions", Some(&token))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn the_prompt_stream_refuses_unknown_and_stopped_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/sessions/nope/prompt",
                Some("global-token"),
                r#"{"prompt":"hi"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let id = seed_session(&state);
        let store = rig_runtime_core::store::SessionStore::open(dir.path()).expect("store");
        let mut record = store.get(&id).expect("get").expect("record");
        record.status = SessionStatus::Stopped;
        store.upsert(&record).expect("upsert");
        let response = router(state.clone())
            .oneshot(post(
                &format!("/v1/sessions/{id}/prompt"),
                Some("global-token"),
                r#"{"prompt":"hi"}"#,
            ))
            .await
            .expect("router");
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("resume it first"));

        let (status, _) = call(
            state,
            post(
                &format!("/v1/sessions/{id}/prompt"),
                None,
                r#"{"prompt":"hi"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn a_create_records_the_workspace_it_builds_from() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let mut spec = SessionSpec {
            id: uuid::Uuid::new_v4().to_string(),
            name: None,
            agent: "deepwriter".to_string(),
            backend: "nix".to_string(),
            work: None,
            workdir: None,
            guest_workdir: None,
            env: Default::default(),
            workspace: Some("/home/dev/project".to_string()),
            pull: Default::default(),
            home_seed: None,
            bag: None,
            creator_token: None,
        };
        let record = state.registry.begin_create(&mut spec).expect("create");
        let stored = state.registry.get(&record.id).unwrap().unwrap();
        assert_eq!(stored.workspace.as_deref(), Some("/home/dev/project"));
    }

    fn git_available() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_ok()
    }

    fn init_repo(dir: &std::path::Path) {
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

    #[tokio::test]
    async fn context_route_is_token_scoped_and_redacts_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("context.json"),
            r#"{"projectId":7,"gitlabToken":"glpat-secret"}"#,
        )
        .unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        // No credential is rejected.
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/context"), None),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // The global bearer sees the context, with secrets redacted.
        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/context"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sessionId"], id);
        assert_eq!(body["context"]["projectId"], json!(7));
        assert_eq!(body["context"]["gitlabToken"], json!("[redacted]"));

        // A token without a data scope is rejected.
        let read = state
            .tokens
            .mint(TokenSpec::session(&id, &["read"], 60_000));
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/context?access_token={}", read.token),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // A context-scoped token for this session is accepted.
        let scoped = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::CONTEXT], 60_000));
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/context?access_token={}", scoped.token),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn session_data_route_rejects_a_cross_session_token() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);
        let other = state.tokens.mint(TokenSpec::session(
            "someone-else",
            &[scope::CONTEXT],
            60_000,
        ));
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/context?access_token={}", other.token),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// Every scope against the routes that exist today. The matrix is the guard
    /// for the one-token-model refactor: a route that stops checking a scope, or
    /// a token that starts satisfying one it was not minted with, fails here.
    #[test]
    fn enter_routes_are_the_ones_rig_shell_calls() {
        use axum::http::Method;
        assert_eq!(
            enter_route(&Method::GET, "/sessions"),
            Some(EnterRoute::List)
        );
        assert_eq!(
            enter_route(&Method::GET, "/v1/sessions"),
            Some(EnterRoute::List)
        );
        for (method, path) in [
            (Method::GET, "/sessions/s1"),
            (Method::GET, "/sessions/by-name/s1"),
            (Method::GET, "/sessions/s1/shell"),
            (Method::POST, "/sessions/s1/resume"),
        ] {
            assert_eq!(
                enter_route(&method, path),
                Some(EnterRoute::Session("s1".to_string())),
                "{method} {path}"
            );
        }
        assert_eq!(
            enter_route(&Method::GET, "/sessions/by-name/a%20b"),
            Some(EnterRoute::Session("a b".to_string()))
        );
        for (method, path) in [
            (Method::DELETE, "/sessions/s1"),
            (Method::POST, "/sessions/s1/stop"),
            (Method::POST, "/sessions/s1/export"),
            (Method::GET, "/sessions/s1/attach"),
            (Method::POST, "/sessions/s1/token"),
            (Method::POST, "/sessions/import"),
            (Method::POST, "/gc"),
            (Method::GET, "/tokens"),
        ] {
            assert_eq!(enter_route(&method, path), None, "{method} {path}");
        }
    }

    /// `rig shell <session>` and `rig shell .` with a token that may enter
    /// the session: its info, the session, the listing, the WebSocket.
    #[tokio::test]
    async fn a_token_that_may_enter_a_session_opens_its_shell() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);
        let other = seed_session_with_fs(&state, dir.path(), &home, &workdir);
        let acp = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::ACP], 60_000))
            .token;
        let context = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::CONTEXT], 60_000))
            .token;

        for uri in [
            format!("/v1/sessions/{id}"),
            format!("/v1/sessions/{id}/shell"),
        ] {
            let (status, _) = call(state.clone(), get(&uri, Some(&acp))).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            let (status, _) = call(state.clone(), get(&uri, Some(&context))).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        }
        // Another session reads as missing.
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{other}/shell"), Some(&acp)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let query: std::collections::HashMap<String, String> =
            [("access_token".to_string(), acp.clone())].into();
        assert!(ws::enterable_for_test(&state, &id, &query).is_ok());
        assert!(ws::enterable_for_test(&state, &other, &query).is_err());
        let query: std::collections::HashMap<String, String> =
            [("access_token".to_string(), context)].into();
        assert!(ws::enterable_for_test(&state, &id, &query).is_err());
    }

    #[tokio::test]
    async fn scope_matrix_against_routes() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        // Data routes accept context, git, or acp; session creation does not.
        let allowed_on_data = [scope::CONTEXT, scope::GIT, scope::ACP];
        for granted in [
            scope::ACP,
            scope::CONTEXT,
            scope::GIT,
            scope::UPLOAD,
            scope::SESSION_CREATE,
            scope::WEB,
        ] {
            let minted = state
                .tokens
                .mint(TokenSpec::session(&id, &[granted], 60_000));
            let expected = if allowed_on_data.contains(&granted) {
                StatusCode::OK
            } else {
                StatusCode::UNAUTHORIZED
            };
            let (status, _) = call(
                state.clone(),
                get(
                    &format!("/v1/sessions/{id}/context?access_token={}", minted.token),
                    None,
                ),
            )
            .await;
            assert_eq!(status, expected, "context route with scope {granted}");

            // The administrative API is never reachable with a session token,
            // whatever it was minted with.
            let (status, _) = call(state.clone(), post("/v1/gc", Some(&minted.token), "")).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "admin route with scope {granted}"
            );
            // The listing `rig shell .` reads answers to `acp` alone, with the
            // one session the token is bound to.
            let (status, body) =
                call(state.clone(), get("/v1/sessions", Some(&minted.token))).await;
            if granted == scope::ACP {
                assert_eq!(status, StatusCode::OK);
                assert_eq!(body["sessions"][0]["id"], id.as_str());
                assert_eq!(body["sessions"].as_array().map(Vec::len), Some(1));
            } else {
                assert_eq!(
                    status,
                    StatusCode::UNAUTHORIZED,
                    "list with scope {granted}"
                );
            }
        }

        // The administrative token still reaches both.
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/context"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(state, get("/v1/sessions", Some("global-token"))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn the_wildcard_scope_cannot_be_minted() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);
        let (status, _) = call(
            state,
            post(
                &format!("/v1/sessions/{id}/token"),
                Some("global-token"),
                r#"{"scopes":["*"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn git_routes_read_the_workdir() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        init_repo(&workdir);
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/git/status"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["clean"], json!(true));

        std::fs::write(workdir.join("new.txt"), "x\n").unwrap();
        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/git/status"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["clean"], json!(false));
        assert!(body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == json!("new.txt")));

        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/git/diff"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["untracked"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "new.txt"));
    }

    #[tokio::test]
    async fn files_route_lists_the_workdir() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        init_repo(&workdir);
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/files"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let files = body["files"].as_array().unwrap();
        assert!(files.iter().any(|f| f == "tracked.txt"));
        assert!(files
            .iter()
            .all(|f| !f.as_str().unwrap_or("").starts_with(".git/")));

        std::fs::write(workdir.join("later.txt"), "x\n").unwrap();
        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/files"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "later.txt"));
    }

    #[tokio::test]
    async fn files_route_lists_the_agent_root_and_previews_files() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".config/app")).unwrap();
        std::fs::write(home.join(".config/app/settings.json"), "{\"ok\":true}\n").unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        init_repo(&workdir);
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/files?root=1"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let files = body["files"].as_array().unwrap();
        assert!(files
            .iter()
            .any(|f| f == "home/agent/.config/app/settings.json"));
        assert!(files.iter().any(|f| f == "home/agent/workdir/tracked.txt"));

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/file?path=home/agent/workdir/tracked.txt"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["content"], json!("one\n"));
        assert_eq!(body["binary"], json!(false));

        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/file?path=/etc/passwd"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// A session created for an editor lists and previews its workdir at the
    /// client path, which is where the editor will open the file.
    /// An unknown agent gets the runtime's own error page, not a bare body.
    #[tokio::test]
    async fn an_unknown_agent_renders_an_error_page() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call_raw(state, get("/agents/ghost", None)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(
            body.contains("Agent not found"),
            "{}",
            &body[..body.len().min(200)]
        );
    }

    #[tokio::test]
    async fn files_route_follows_the_guest_workdir() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        init_repo(&workdir);
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        // Repoint the session at a client path the way a create request does.
        let store = rig_runtime_core::store::SessionStore::open(dir.path()).expect("store");
        let mut record = store.get(&id).expect("get").expect("record");
        let mut fs = record.fs.clone().expect("fs");
        fs.guest_workdir = "/home/dev/project".to_string();
        record.fs = Some(fs);
        store.upsert(&record).expect("upsert");

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/files?root=1"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let files = body["files"].as_array().unwrap();
        assert!(
            files.iter().any(|f| f == "home/dev/project/tracked.txt"),
            "{files:?}"
        );
        assert!(!files.iter().any(|f| f == "home/agent/workdir/tracked.txt"));

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/file?path=home/dev/project/tracked.txt"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["content"], json!("one\n"));
    }

    fn upload_request(uri: &str, bearer: &str, bytes: Vec<u8>) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
            .body(Body::from(bytes))
            .expect("request")
    }

    #[tokio::test]
    async fn an_upload_lands_in_the_home_and_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let (status, body) = call(
            state.clone(),
            upload_request(
                &format!("/v1/sessions/{id}/files?path=shots/hi.png"),
                "global-token",
                b"\x89PNG binary".to_vec(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["path"], json!("/home/agent/uploads/shots/hi.png"));
        assert_eq!(body["size"], json!(11));
        assert_eq!(
            std::fs::read(home.join("uploads/shots/hi.png")).unwrap(),
            b"\x89PNG binary"
        );
        // Uploads never touch the workdir.
        assert!(!workdir.join("shots").exists());

        // The virtual root lists it for the Files tab.
        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/files?root=1"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let files = body["files"].as_array().unwrap();
        assert!(
            files.iter().any(|f| f == "home/agent/uploads/shots/hi.png"),
            "{files:?}"
        );
    }

    #[tokio::test]
    async fn an_upload_needs_the_upload_scope() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let reader = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::CONTEXT], 60_000));
        let (status, _) = call(
            state.clone(),
            upload_request(
                &format!("/v1/sessions/{id}/files?path=a.txt"),
                &reader.token,
                b"hi".to_vec(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a reader cannot upload");

        let uploader = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::UPLOAD], 60_000));
        let (status, _) = call(
            state.clone(),
            upload_request(
                &format!("/v1/sessions/{id}/files?path=a.txt"),
                &uploader.token,
                b"hi".to_vec(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);

        // The uploader cannot read files back with that scope alone.
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/context?access_token={}", uploader.token),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn an_upload_refuses_escapes_and_oversized_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        for path in ["../escape.txt", ".ssh/id", "a//b"] {
            let (status, _) = call(
                state.clone(),
                upload_request(
                    &format!("/v1/sessions/{id}/files?path={path}"),
                    "global-token",
                    b"x".to_vec(),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        }
        assert!(!dir.path().join("escape.txt").exists());

        let oversized = vec![0u8; max_upload_bytes() + 1];
        let (status, _) = call(
            state.clone(),
            upload_request(
                &format!("/v1/sessions/{id}/files?path=big.bin"),
                "global-token",
                oversized,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn a_connect_ticket_redeems_into_a_scoped_token_once() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());

        let (status, body) = call(
            state.clone(),
            post("/v1/connect-tickets", Some("global-token"), ""),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let ticket = body["ticket"].as_str().expect("ticket").to_string();
        assert_eq!(
            body["scopes"],
            json!(["session:create", "acp", "context", "git", "upload"])
        );

        let (status, body) = call(
            state.clone(),
            post(
                "/v1/connect-tickets/redeem",
                None,
                &json!({ "ticket": ticket }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "the ticket is the credential");
        let token = body["token"].as_str().expect("token").to_string();

        // The token creates a session...
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/sessions",
                Some(&token),
                &json!({ "agent": "deepwriter" }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);

        // ...lists the sessions it may enter (with `acp`, the ones it
        // created)...
        let (status, body) = call(state.clone(), get("/v1/sessions", Some(&token))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sessions"].as_array().map(Vec::len), Some(1));
        // ...and nothing administrative.
        let (status, _) = call(state.clone(), post("/v1/gc", Some(&token), "")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // The ticket is spent.
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/connect-tickets/redeem",
                None,
                &json!({ "ticket": ticket }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_session_token_cannot_create_sessions_even_with_the_scope() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);
        let minted = state.tokens.mint(TokenSpec::session(
            &id,
            &[scope::SESSION_CREATE, scope::ACP],
            60_000,
        ));
        let (status, _) = call(
            state,
            post(
                "/v1/sessions",
                Some(&minted.token),
                &json!({ "agent": "deepwriter" }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn mint_endpoints_require_bearer_auth() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);

        let (status, _) = call(state.clone(), post("/v1/login-tickets", None, "")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(
            state.clone(),
            post(&format!("/v1/sessions/{id}/token"), None, ""),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn login_ticket_is_one_time_at_the_http_layer() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call(
            state.clone(),
            post("/v1/login-tickets", Some("global-token"), ""),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let token = body["token"].as_str().expect("token").to_string();
        assert!(state.tokens.redeem(&token).is_some());
        assert!(!state.tokens.redeem(&token).is_some());
    }

    #[tokio::test]
    async fn mint_returns_a_token_scoped_to_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);

        let (status, body) = call(
            state.clone(),
            post(
                &format!("/v1/sessions/{id}/token"),
                Some("global-token"),
                "",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["sessionId"].as_str(), Some(id.as_str()));
        assert_eq!(body["scopes"], json!(["acp", "context", "git"]));
        let token = body["token"].as_str().expect("token");
        let minted = state.tokens.validate(token).expect("valid token");
        assert_eq!(minted.session_id.as_deref(), Some(id.as_str()));
        assert!(minted.allows(scope::ACP));

        // Revoking the session drops it.
        assert_eq!(state.tokens.revoke_session(&id), 1);
        assert!(state.tokens.validate(token).is_none());
    }

    #[tokio::test]
    async fn mint_rejects_an_unknown_session() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call(
            state,
            post(
                "/v1/sessions/does-not-exist/token",
                Some("global-token"),
                "",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn mint_honors_requested_ttl_and_scopes() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);
        let (status, body) = call(
            state.clone(),
            post(
                &format!("/v1/sessions/{id}/token"),
                Some("global-token"),
                r#"{"scopes":["read"],"ttlMs":3600000}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["scopes"], json!(["read"]));
        let token = body["token"].as_str().expect("token");
        let minted = state.tokens.validate(token).unwrap();
        assert!(!minted.allows(scope::ACP));
        // The requested hour is within the cap.
        assert!(minted.expires_at > chrono::Utc::now().timestamp_millis() + 3_000_000);
    }

    async fn call_raw(state: AppState, request: Request<Body>) -> (StatusCode, String) {
        let response = router(state).oneshot(request).await.expect("router");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    fn form_request(uri: &str, body: &str, token: Option<&str>) -> Request<Body> {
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

    /// The page lists what the configured repositories publish alongside the
    /// local images, and the marker is on the catalog-only row.
    #[tokio::test]
    async fn the_homepage_lists_catalog_only_agents() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let body = r#"{"repo":"https://repo.test","agents":[{"kind":"agent","name":"operator","latest":"latest","description":"d","image":"https://repo.test/agents/operator/tags/latest","avatarUrl":""}],"layers":[]}"#;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub repo");
        let port = listener.local_addr().expect("stub address").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut socket) = stream else { return };
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.flush();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let mut state = test_state(dir.path());
        state.repositories = Arc::new(vec![format!("http://127.0.0.1:{port}")]);
        let (status, html) = call_raw(state, get("/", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("operator"), "the catalog row is on the page");
        assert!(html.contains("pulls on first start"));
        // The catalog row's hint is what the combobox renders as list text.
        assert!(html.contains("@latest · pulls on first start"));
    }

    /// A repository the runtime cannot reach must not take the page down.
    #[tokio::test]
    async fn an_unreachable_repository_still_serves_the_homepage() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = test_state(dir.path());
        // Port 1 has nothing listening on it in the test container.
        state.repositories = Arc::new(vec!["http://127.0.0.1:1".to_string()]);
        let (status, html) = call_raw(state, get("/", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Start a session"));
    }

    /// The picker stays free-text: a ref in no catalog is still accepted and
    /// creates a session, which then settles as `failed` because nothing serves
    /// it — the point is that it is submitted, not rejected.
    #[tokio::test]
    async fn a_pasted_ref_outside_every_catalog_still_creates() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call_raw(
            state.clone(),
            form_request(
                "/sessions",
                "agent=https%3A%2F%2Fnowhere.invalid%2Fagents%2Fghost%2Ftags%2Flatest&prompt=",
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let created = state
            .registry
            .list()
            .expect("list")
            .into_iter()
            .find(|record| record.agent.contains("ghost/tags/latest"))
            .expect("the pasted ref was accepted");
        assert_eq!(
            created.agent,
            "https://nowhere.invalid/agents/ghost/tags/latest"
        );
    }

    /// An unauthenticated form post is still refused.
    #[tokio::test]
    async fn the_start_form_requires_the_token_cookie() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call_raw(
            state,
            form_request("/sessions", "agent=ghost%40latest&prompt=", None),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// A bad environment line keeps the chrome and a way back.
    #[tokio::test]
    async fn a_bad_environment_line_renders_an_html_page() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call_raw(
            state,
            form_request(
                "/sessions",
                "agent=echo&env=BROKEN+line",
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("environment line 1"), "{body}");
        assert!(body.contains("Back to sessions"), "{body}");
        assert!(body.contains("Cannot start the session"), "{body}");
    }

    /// An unknown session renders a page instead of a bare string.
    #[tokio::test]
    async fn an_unknown_session_renders_an_html_page() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call_raw(state, get("/sessions/does-not-exist", None)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("Session not found"), "{body}");
        assert!(body.contains("Back to sessions"), "{body}");
    }

    /// A deployed page must not be reused from the browser cache.
    #[tokio::test]
    async fn html_pages_are_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let response = router(state).oneshot(get("/", None)).await.expect("router");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store")
        );
    }

    /// Saving the token on a session page returns to that page.
    #[tokio::test]
    async fn saving_the_token_returns_to_the_session_referer() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let request = Request::builder()
            .method("POST")
            .uri("/settings/token")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::REFERER, "http://localhost:7443/sessions/ui-live")
            .body(Body::from("token=dev"))
            .expect("form request");
        let response = router(state).oneshot(request).await.expect("router");
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some("/sessions/ui-live")
        );
    }

    /// A stale one-time login link is a page, not bare text.
    #[tokio::test]
    async fn an_expired_login_ticket_renders_a_page() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call_raw(state, get("/?login=bogus", None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body.contains("Login link expired"), "{body}");
        assert!(body.contains("Back to sessions"), "{body}");
    }

    fn put(uri: &str, bearer: &str, body: &str) -> Request<Body> {
        Request::builder()
            .method("PUT")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
            .body(Body::from(body.to_string()))
            .expect("request")
    }

    #[tokio::test]
    async fn a_jwt_token_carries_its_bag_into_the_sessions_it_creates() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, minted) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some("global-token"),
                &json!({
                    "label": "agency acme",
                    "scopes": ["session:create", "tokens:mint", "secrets:write"],
                    "agents": ["deepwriter"],
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{minted}");
        let token = minted["token"].as_str().unwrap().to_string();
        let jti = minted["id"].as_str().unwrap().to_string();
        assert!(token.starts_with("rigjwt1."));

        // The token writes its own bag; names are visible, values never.
        let (status, _) = call(
            state.clone(),
            put(
                &format!("/v1/tokens/{jti}/secrets/GITLAB_TOKEN"),
                &token,
                r#"{"value":"glpat-from-bag"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, shown) = call(
            state.clone(),
            get(&format!("/v1/tokens/{jti}"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(shown["secrets"], json!(["GITLAB_TOKEN"]));
        let (_, listed) = call(state.clone(), get("/v1/tokens", Some("global-token"))).await;
        assert!(!listed.to_string().contains("glpat-from-bag"));
        assert!(listed.to_string().contains("GITLAB_TOKEN"));

        // The agents list holds at create.
        let (status, _) = call(
            state.clone(),
            post("/v1/sessions", Some(&token), r#"{"agent":"coder"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, created) = call(
            state.clone(),
            post(
                "/v1/sessions",
                Some(&token),
                r#"{"agent":"deepwriter","env":{"OTHER":"from-create"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert!(!created.to_string().contains("glpat-from-bag"));
        let id = created["id"].as_str().unwrap().to_string();
        let record = state.registry.get(&id).unwrap().unwrap();
        assert_eq!(record.token_jti.as_deref(), Some(jti.as_str()));
        assert_eq!(record.secret_env()["GITLAB_TOKEN"], "glpat-from-bag");
        assert_eq!(record.secret_env()["OTHER"], "from-create");

        // A rotated value reaches the session on the next request that carries
        // the token for it.
        let (status, _) = call(
            state.clone(),
            put(
                &format!("/v1/tokens/{jti}/secrets/GITLAB_TOKEN"),
                &token,
                r#"{"value":"glpat-rotated"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(
            state.registry.get(&id).unwrap().unwrap().bag["GITLAB_TOKEN"],
            "glpat-from-bag"
        );
        let _ = call(
            state.clone(),
            post(&format!("/v1/sessions/{id}/resume"), Some(&token), ""),
        )
        .await;
        assert_eq!(
            state.registry.get(&id).unwrap().unwrap().bag["GITLAB_TOKEN"],
            "glpat-rotated"
        );

        // A child starts with a copy and dies with its parent.
        let (status, child) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some(&token),
                r#"{"label":"reviewer","scopes":["session:create"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{child}");
        assert_eq!(child["secrets"], json!(["GITLAB_TOKEN"]));
        assert_eq!(child["agents"], json!(["deepwriter"]));
        let child_token = child["token"].as_str().unwrap().to_string();
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some(&child_token),
                r#"{"scopes":["session:create"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "no tokens:mint");
        let (status, _) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{jti}"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        for revoked in [&token, &child_token] {
            let (status, _) = call(
                state.clone(),
                post("/v1/sessions", Some(revoked), r#"{"agent":"deepwriter"}"#),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
    }

    /// Mint a JWT as the administrator; returns `(token, jti)`.
    async fn mint_jwt(state: &AppState, body: serde_json::Value) -> (String, String) {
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
    async fn connect_token(state: &AppState) -> String {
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
    fn seed_owned(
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
        };
        let id = state.registry.begin_create(&mut spec).expect("create").id;
        let store = rig_runtime_core::store::SessionStore::open(dir).expect("store");
        let mut record = store.get(&id).unwrap().unwrap();
        record.status = status;
        store.upsert(&record).unwrap();
        id
    }

    /// A connect link's token (opaque, `acp`, bound to no session) lists,
    /// reads, resumes and enters only the sessions it created, on every
    /// surface; the administrator keeps reaching all of them.
    #[tokio::test]
    async fn a_connect_token_reaches_only_the_sessions_it_created() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();
        let theirs = seed_session_with_fs(&state, dir.path(), &home, &workdir);
        let token = connect_token(&state).await;

        let (status, created) = call(
            state.clone(),
            post("/v1/sessions", Some(&token), r#"{"agent":"deepwriter"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let mine = created["id"].as_str().unwrap().to_string();
        let record = state.registry.get(&mine).unwrap().unwrap();
        assert_eq!(
            record.creator_token.as_deref(),
            Some(rig_runtime_core::tokens::token_id(&token).as_str())
        );

        let (_, listed) = call(state.clone(), get("/v1/sessions", Some(&token))).await;
        let ids: Vec<&str> = listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["id"].as_str())
            .collect();
        assert!(ids.contains(&mine.as_str()), "{listed}");
        assert!(!ids.contains(&theirs.as_str()), "{listed}");
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{mine}"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        for request in [
            get(&format!("/v1/sessions/{theirs}"), Some(&token)),
            get(&format!("/v1/sessions/{theirs}/shell"), Some(&token)),
            post(&format!("/v1/sessions/{theirs}/resume"), Some(&token), ""),
        ] {
            let uri = request.uri().to_string();
            let (status, _) = call(state.clone(), request).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{theirs}/context"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let query: std::collections::HashMap<String, String> =
            [("access_token".to_string(), token.clone())].into();
        assert!(ws::enterable_for_test(&state, &theirs, &query).is_err());

        let (_, all) = call(state.clone(), get("/v1/sessions", Some("global-token"))).await;
        assert_eq!(all["sessions"].as_array().unwrap().len(), 2);

        // A ticket minted on a session's page hands that session over, so
        // `rig acp --session` from that page reaches it.
        let (status, ticket) = call(
            state.clone(),
            post(
                "/v1/connect-tickets",
                Some("global-token"),
                &json!({ "session": theirs }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let (_, redeemed) = call(
            state.clone(),
            post(
                "/v1/connect-tickets/redeem",
                None,
                &json!({ "ticket": ticket["ticket"] }).to_string(),
            ),
        )
        .await;
        let handed = redeemed["token"].as_str().unwrap().to_string();
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{theirs}"), Some(&handed)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{theirs}"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "only the handed token");
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/connect-tickets",
                Some("global-token"),
                r#"{"session":"no-such-session"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// Send one JSON-RPC message to `/v1/acp` over HTTP.
    fn acp_post(token: &str, connection: Option<&str>, body: serde_json::Value) -> Request<Body> {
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
    async fn acp_answer(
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

    /// The HTTP transport of `/v1/acp` takes the tokens the WebSocket takes,
    /// under the same rules, and keeps a token's connections to that token.
    #[tokio::test]
    async fn a_jwt_drives_acp_over_http_under_the_websocket_rules() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (token, jti) = mint_jwt(
            &state,
            json!({"label": "editor", "scopes": ["acp", "session:create"], "agents": ["echo"]}),
        )
        .await;
        let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": 1}});

        // No credential, or one without `acp`: refused.
        let anonymous = Request::builder()
            .method("POST")
            .uri("/v1/acp")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(initialize.to_string()))
            .unwrap();
        let (status, _) = call(state.clone(), anonymous).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (no_acp, _) = mint_jwt(&state, json!({"scopes": ["session:create"]})).await;
        let (status, _) = call(state.clone(), acp_post(&no_acp, None, initialize.clone())).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let response = router(state.clone())
            .oneshot(acp_post(&token, None, initialize.clone()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let connection = response.headers()["acp-connection-id"]
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(state.acp_http.len(), 1, "one router for the token");

        // The token's `agents` claim holds at `session/new`, as on a WebSocket.
        let new = |id: u64, agent: &str| {
            json!({"jsonrpc": "2.0", "id": id, "method": "session/new", "params": {
                "cwd": "/home/dev/project", "mcpServers": [],
                "_meta": {"rig": {"agent": agent,
                    "workdir": {"kind": "persistent", "name": "project"}}}}})
        };
        let (status, _) = call(
            state.clone(),
            acp_post(&token, Some(&connection), new(2, "deepwriter")),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let refused = acp_answer(&state, &token, &connection, 2).await;
        assert_eq!(
            refused["error"]["message"],
            json!("this token cannot create deepwriter sessions"),
            "{refused}"
        );

        // A session it creates is its own and carries its bag; one created
        // without an agent waits unbound with the bag on the row.
        let (status, _) = call(
            state.clone(),
            put(
                &format!("/v1/tokens/{jti}/secrets/GITLAB_TOKEN"),
                "global-token",
                r#"{"value":"glpat-http"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let unbound = json!({"jsonrpc": "2.0", "id": 3, "method": "session/new", "params": {
            "cwd": "/home/dev/project", "mcpServers": [],
            "_meta": {"rig": {"workdir": {"kind": "persistent", "name": "project"}}}}});
        call(state.clone(), acp_post(&token, Some(&connection), unbound)).await;
        let created = acp_answer(&state, &token, &connection, 3).await;
        let id = created["result"]["sessionId"]
            .as_str()
            .expect("an id")
            .to_string();
        let record = state.registry.get(&id).unwrap().unwrap();
        assert_eq!(record.token_jti.as_deref(), Some(jti.as_str()));
        assert_eq!(record.secret_env()["GITLAB_TOKEN"], "glpat-http");

        // Another token cannot use this token's connection.
        let (other, _) = mint_jwt(&state, json!({"scopes": ["acp"]})).await;
        let (status, _) = call(
            state.clone(),
            acp_post(&other, Some(&connection), new(4, "echo")),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Revoked, it reaches nothing, and its sessions are retired.
        let (status, _) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{jti}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            state.clone(),
            acp_post(&token, Some(&connection), new(5, "echo")),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(
            state.registry.get(&id).unwrap().is_none(),
            "unbound: deleted"
        );
    }

    /// The web UI's start form takes a JWT cookie with `web` and
    /// `session:create`: its `agents` list holds and its bag goes in.
    #[tokio::test]
    async fn a_jwt_cookie_starts_sessions_from_the_form() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (token, jti) = mint_jwt(
            &state,
            json!({"scopes": ["web", "session:create"], "agents": ["deepwriter"]}),
        )
        .await;
        let (status, _) = call(
            state.clone(),
            put(
                &format!("/v1/tokens/{jti}/secrets/GITLAB_TOKEN"),
                "global-token",
                r#"{"value":"glpat-form"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (status, page) = call_raw(
            state.clone(),
            form_request("/sessions", "agent=coder&prompt=", Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(page.contains("cannot create coder sessions"), "{page}");

        let (status, _) = call_raw(
            state.clone(),
            form_request("/sessions", "agent=deepwriter&prompt=", Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let record = state
            .registry
            .list()
            .unwrap()
            .into_iter()
            .find(|record| record.agent == "deepwriter")
            .expect("created");
        assert_eq!(record.token_jti.as_deref(), Some(jti.as_str()));
        assert_eq!(record.secret_env()["GITLAB_TOKEN"], "glpat-form");

        // The page offers the form to it; stopping stays administrative.
        let (_, html) = call_raw(state.clone(), get_with_cookie("/", &token)).await;
        assert!(html.contains("It starts sessions"), "settings panel");
        assert!(!html.contains("Set an API token in"), "the form is enabled");
        let (status, _) = call_raw(
            state.clone(),
            form_request(&format!("/sessions/{}/stop", record.id), "", Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Without `web` the cookie starts nothing.
        let (no_web, _) = mint_jwt(&state, json!({"scopes": ["session:create"]})).await;
        let (status, _) = call_raw(
            state.clone(),
            form_request("/sessions", "agent=deepwriter&prompt=", Some(&no_web)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// Revoking a token stops and archives the sessions it and its
    /// descendants created, and drops their copy of the bag; other sessions
    /// keep running. The same holds for an opaque token.
    #[tokio::test]
    async fn revoking_a_token_retires_the_sessions_it_created() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (token, jti) =
            mint_jwt(&state, json!({"scopes": ["session:create", "tokens:mint"]})).await;
        let (status, child) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some(&token),
                r#"{"scopes":["session:create"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{child}");
        let child_jti = child["id"].as_str().unwrap().to_string();
        let bag = |jti: &str| {
            Some(rig_runtime_core::session::SessionBag {
                jti: jti.to_string(),
                values: [("GITLAB_TOKEN".to_string(), "glpat-x".to_string())].into(),
            })
        };
        let parents = seed_owned(&state, dir.path(), bag(&jti), None, SessionStatus::Stopped);
        let childs = seed_owned(
            &state,
            dir.path(),
            bag(&child_jti),
            None,
            SessionStatus::Stopped,
        );
        let admins = seed_owned(&state, dir.path(), None, None, SessionStatus::Stopped);

        let (status, answer) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{jti}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let mut retired: Vec<&str> = answer["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        retired.sort();
        let mut expected = vec![parents.as_str(), childs.as_str()];
        expected.sort();
        assert_eq!(retired, expected);
        for id in [&parents, &childs] {
            let record = state.registry.get(id).unwrap().unwrap();
            assert_eq!(record.status, SessionStatus::Archived, "{id}");
            assert!(record.bag.is_empty(), "the bag copy goes");
            assert!(record.token_jti.is_some(), "who created it stays");
        }
        assert_eq!(
            state.registry.get(&admins).unwrap().unwrap().status,
            SessionStatus::Stopped
        );

        // An opaque token: the administrator revokes it by id.
        let connect = connect_token(&state).await;
        let id = rig_runtime_core::tokens::token_id(&connect);
        let its = seed_owned(
            &state,
            dir.path(),
            None,
            Some(id.clone()),
            SessionStatus::Stopped,
        );
        let (status, answer) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{id}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["sessions"], json!([its]));
        assert_eq!(
            state.registry.get(&its).unwrap().unwrap().status,
            SessionStatus::Archived
        );
    }

    /// `rig runner rm` names its login by the hash prefix of the secret: a
    /// JWT or an opaque token revokes itself that way, and no other token.
    #[tokio::test]
    async fn a_token_revokes_itself_by_its_own_id() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (jwt, jti) = mint_jwt(&state, json!({"scopes": ["acp"]})).await;
        let own = rig_runtime_core::tokens::token_id(&jwt);
        let (status, answer) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{own}"), Some(&jwt)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["revoked"], json!([jti]));
        assert!(state.tokens.validate(&jwt).is_none());

        let first = connect_token(&state).await;
        let second = connect_token(&state).await;
        let (status, _) = call(
            state.clone(),
            delete(
                &format!("/v1/tokens/{}", rig_runtime_core::tokens::token_id(&second)),
                Some(&first),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "not its own");
        assert!(state.tokens.validate(&second).is_some());
        let (status, _) = call(
            state.clone(),
            delete(
                &format!("/v1/tokens/{}", rig_runtime_core::tokens::token_id(&first)),
                Some(&first),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(state.tokens.validate(&first).is_none());
    }

    /// Replacing a live token is not a revocation of its work: its sessions
    /// move to the new token and keep their status. Tokens it minted are
    /// revoked with it, and their sessions retired as on any revocation.
    #[tokio::test]
    async fn a_replacement_keeps_the_old_tokens_sessions_and_retires_its_childrens() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (old, jti) = mint_jwt(
            &state,
            json!({"scopes": ["acp", "session:create", "tokens:mint"]}),
        )
        .await;
        let (status, child) = call(
            state.clone(),
            post("/v1/tokens", Some(&old), r#"{"scopes":["session:create"]}"#),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{child}");
        let child_jti = child["id"].as_str().unwrap().to_string();
        let bag = |jti: &str| {
            Some(rig_runtime_core::session::SessionBag {
                jti: jti.to_string(),
                values: Default::default(),
            })
        };
        let olds = seed_owned(&state, dir.path(), bag(&jti), None, SessionStatus::Stopped);
        let childs = seed_owned(
            &state,
            dir.path(),
            bag(&child_jti),
            None,
            SessionStatus::Stopped,
        );

        let (status, answer) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some("global-token"),
                &json!({ "scopes": ["acp", "session:create"], "replaces": old }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
        assert_eq!(
            answer["replaced"],
            json!({ "id": jti, "sessions": 1, "retired": [childs] })
        );
        let kept = state.registry.get(&olds).unwrap().unwrap();
        assert_eq!(kept.status, SessionStatus::Stopped, "not retired");
        assert_eq!(kept.token_jti.as_deref(), answer["id"].as_str());
        let retired = state.registry.get(&childs).unwrap().unwrap();
        assert_eq!(retired.status, SessionStatus::Archived);
        assert!(state.tokens.validate(&old).is_none());
    }

    /// A box re-mints T3's token when it stops validating: the replacement
    /// owns the sessions the old one created, so the editor's threads load.
    #[tokio::test]
    async fn a_replacement_token_owns_the_sessions_of_the_one_it_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let mint = |body: serde_json::Value, bearer: &'static str| {
            post("/v1/tokens", Some(bearer), &body.to_string())
        };
        let scopes = json!(["acp", "session:create", "upload"]);
        let (status, first) = call(
            state.clone(),
            mint(
                json!({ "label": "t3 on box", "scopes": scopes }),
                "global-token",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        let old = first["token"].as_str().unwrap().to_string();
        let old_id = first["id"].as_str().unwrap().to_string();
        let (status, created) = call(
            state.clone(),
            post("/v1/sessions", Some(&old), r#"{"agent":"deepwriter"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let session = created["id"].as_str().unwrap().to_string();
        let (status, _) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{old_id}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Only the administrator replaces a token.
        let (status, child) = call(
            state.clone(),
            mint(
                json!({ "scopes": ["tokens:mint", "acp", "session:create"] }),
                "global-token",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let minter = child["token"].as_str().unwrap().to_string();
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some(&minter),
                &json!({ "scopes": ["acp"], "replaces": old }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, second) = call(
            state.clone(),
            mint(
                json!({ "label": "t3 on box", "scopes": scopes, "replaces": old }),
                "global-token",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{second}");
        assert_eq!(
            second["replaced"],
            json!({ "id": old_id, "sessions": 1, "retired": [] })
        );
        let new = second["token"].as_str().unwrap().to_string();
        let new_id = second["id"].as_str().unwrap().to_string();
        // Revoking retired the session; the replacement owns it as it is,
        // archived, and a resume or `session/load` brings it back.
        let record = state.registry.get(&session).unwrap().unwrap();
        assert_eq!(record.token_jti.as_deref(), Some(new_id.as_str()));
        assert_eq!(record.status, SessionStatus::Archived);
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{session}"), Some(&new)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{session}"), Some(&old)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

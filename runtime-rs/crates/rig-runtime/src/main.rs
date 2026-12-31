use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    http::header,
    middleware::{self, Next},
    response::IntoResponse,
    routing::{get, post},
    serve::{ListenerExt, TapIo},
    Json, Router,
};
use axum_server::{
    accept::NoDelayAcceptor,
    tls_rustls::{RustlsAcceptor, RustlsConfig},
};
use rig_core::core::error::RigError;
use rig_core::registry::pull::load_user_repositories;
use rig_runtime_core::session::SessionStatus;
use rig_runtime_core::sessions::ShutdownBudget;
use rig_runtime_core::tokens::TokenStore;
use rig_runtime_core::{
    config::RuntimeConfig,
    sessions::SessionRegistry,
    version::{runtime_version, SERVICE},
};
use serde_json::json;

mod acp_transport;
#[cfg(target_os = "linux")]
mod allocator;
mod auth;
#[cfg(test)]
mod client_tests;
mod cut_stream;
mod home_service;
mod homes;
mod minting;
mod overlay;
mod prompt_stream;
mod reject;
mod runner;
mod session_data;
mod session_listeners;
mod session_view;
mod sessions;
mod spool;
mod ssh_server;
mod store_push;
#[cfg(test)]
mod test_support;
mod token_routes;
mod web;
mod webhooks;
mod workdir_authority;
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
    /// What the session list says each session uses, shared by its visitors.
    pub(crate) session_uses: Arc<web::session_use::UseMeter>,
    /// `/v1/acp` over HTTP for non-administrative tokens: one router each.
    pub(crate) acp_http: Arc<acp_transport::HttpRouters>,
}

/// Tests run in the test harness, which is not the helper: point the sandbox
/// at the `rig-runtime` binary cargo built in a directory above it: the profile's
/// (`target/debug`), however deep cargo puts test binaries. Returns whether it
/// exists (cargo builds it for `cargo test -p rig-runtime`).
#[cfg(test)]
pub(crate) fn use_built_sandbox_helper() -> bool {
    let Some(bin) = std::env::current_exe().ok().and_then(|exe| {
        let mut above = exe.ancestors().skip(1).map(|dir| dir.join("rig-runtime"));
        above.find(|bin| bin.is_file())
    }) else {
        return false;
    };
    rig_runtime_core::session_ns::enable_helper_at(bin.to_string_lossy().into_owned());
    true
}

/// What the token upkeep keeps: the sessions whose tokens stay (live or
/// archived, which stay resumable) and the token jtis sessions hold.
#[derive(Debug, Default, PartialEq)]
struct TokenUpkeepSets {
    live: std::collections::HashSet<String>,
    held: std::collections::BTreeSet<String>,
}

/// The upkeep sets from the session list, or its error: a failed list must
/// never read as "no sessions".
fn token_upkeep_sets(
    sessions: Result<Vec<impl AsRef<rig_runtime_core::session::SessionRecord>>, RigError>,
) -> Result<TokenUpkeepSets, RigError> {
    let mut sets = TokenUpkeepSets::default();
    for session in sessions?.iter().map(AsRef::as_ref) {
        if session.status.is_live() || matches!(session.status, SessionStatus::Archived) {
            sets.live.insert(session.id.clone());
        }
        if let Some(jti) = &session.token_jti {
            sets.held.insert(jti.clone());
        }
    }
    Ok(sets)
}

fn main() {
    // `__rig-sandbox …`: this binary as the session sandbox helper. It must run
    // before any thread exists, so before the tokio runtime.
    rig_runtime_core::session_ns::helper_main();
    #[cfg(target_os = "linux")]
    allocator::return_freed_memory();
    rig_runtime_core::session_ns::enable_helper();
    let config = match RuntimeConfig::from_env() {
        Ok(config) => config,
        Err(err) => exit_with(format!("{SERVICE}: {err}")),
    };
    // What the runtime needs is in `config` or in the startup copy of the
    // environment now. Clear the rest from the process environment while it
    // is still single-threaded, so no child inherits a secret and
    // `/proc/<pid>/environ` shows none.
    rig_runtime_core::session_ns::scrub_process_env(rig_core::core::env::kept_in_process);
    serve(config);
}

#[tokio::main]
async fn serve(config: RuntimeConfig) {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // reqwest (`rustls-no-provider`) and axum-server (`tls-rustls-no-provider`)
    // link no crypto provider; install ring before any TLS setup.
    rig_core::core::tls::ensure_crypto_provider();

    if let Err(err) = config.validate() {
        exit_with(format!("{SERVICE}: {err}"));
    }
    if rig_runtime_core::session_ns::runtime_is_root() {
        rig_runtime_core::session_ns::set_data_dir(&config.data_dir);
        if let Err(err) = rig_runtime_core::session_ns::uid_range() {
            exit_with(format!("{SERVICE}: {}", err.message));
        }
        if let Err(err) = rig_runtime_core::session_secrets::check_runtime_secrets_config() {
            exit_with(format!("{SERVICE}: {}", err.message));
        }
        if let Err(err) = rig_runtime_core::session_net::check_config() {
            exit_with(format!("{SERVICE}: {}", err.message));
        }
        // Resolved again now: the operator's names may have changed.
        rig_runtime_core::session_net::refresh_public_hosts(true).await;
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
    if let Err(err) = rig_runtime_core::store::SessionStore::checkpoint_beside(&config.data_dir) {
        rig_runtime_core::log::runtime_log(err.message);
    }
    registry.set_transcript_retention(std::time::Duration::from_millis(
        config.transcript_retention_ms,
    ));
    registry.set_unbound_ttl(std::time::Duration::from_millis(
        config.unbound_session_ttl_ms,
    ));
    registry.set_stopped_archive_after(std::time::Duration::from_millis(
        config.session_stopped_archive_after_ms,
    ));
    match rig_runtime_core::homes::HomeLogins::from_env() {
        Ok(homes) => registry.set_homes(homes),
        Err(err) => exit_with(format!("{SERVICE}: {}", err.message)),
    }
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
    let recovered = tokio::spawn(async move { recover.recover().await });

    let transcript_dist = rig_core::core::env::var("RIG_TRANSCRIPT_DIST")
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
        session_uses: Default::default(),
        acp_http: Default::default(),
    };
    homes::set_runtime_url(config.plain, config.port);
    session_view::start(&state);
    home_service::start(&state, recovered);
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
            // behind, and expired token records go once no session needs
            // their chain (the first tick runs at start). Both need the
            // session list: when it cannot be read, an empty one would drop
            // every live session's tokens and chains, so skip this tick.
            match token_upkeep_sets(reaper.list_without_secrets()) {
                Ok(sets) => {
                    reaper_tokens.retain_sessions(|id| sets.live.contains(id));
                    if let Err(err) = reaper_tokens.prune_expired(&sets.held) {
                        tracing::warn!("token prune failed: {}", err.message);
                    }
                }
                Err(err) => tracing::warn!(
                    "token upkeep skipped: the session list failed: {}",
                    err.message
                ),
            }
            let permit = permits.clone().acquire_owned().await;
            let registry = reaper.clone();
            let grace = std::time::Duration::from_millis(gc_grace_ms);
            let retention = std::time::Duration::from_millis(recycle_retention_ms);
            tokio::spawn(async move {
                let _permit = permit;
                let _ =
                    tokio::task::spawn_blocking(move || registry.gc_tick(grace, retention)).await;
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
    if let Some(addr) = rig_core::core::env::var("RIG_SSH_LISTEN")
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
                axum::serve(no_delay(listener), app)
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
    let ms = rig_core::core::env::var("RIG_SHUTDOWN_TURN_GRACE_MS")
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
    let ms = rig_core::core::env::var("RIG_SHUTDOWN_GRACE_MS")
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

/// `listener` with `TCP_NODELAY` on every connection it accepts. Without it a
/// small frame sent right after another waits until the client acknowledged the
/// first: a network round trip, plus up to 40 ms when the client puts that off.
pub(crate) fn no_delay(
    listener: tokio::net::TcpListener,
) -> TapIo<tokio::net::TcpListener, fn(&mut tokio::net::TcpStream)> {
    listener.tap_io(|stream| {
        // It fails only on a connection the client already reset.
        let _ = stream.set_nodelay(true);
    })
}

/// TLS on connections with `TCP_NODELAY`, for the same reason as [`no_delay`].
fn tls_acceptor(tls: RustlsConfig) -> RustlsAcceptor<NoDelayAcceptor> {
    RustlsAcceptor::new(tls).acceptor(NoDelayAcceptor::new())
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
    let tls = RustlsConfig::from_pem_file(cert, key)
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
    axum_server::bind(addr)
        .acceptor(tls_acceptor(tls))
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
    // Which tenant a session acts for is read from this tree (secrets and
    // scoped network rules).
    rig_runtime_core::session_origin::install_token_tree(bags.tree());
    // The secret checks refuse it in any session env, whatever it came from.
    rig_runtime_core::harness_runner::install_admin_secret(global);
    Ok(TokenStore::with_durable_file(
        global.to_string(),
        TokenStore::DEFAULT_SESSION_TTL_MS,
        &runner_dir.join("tokens.json"),
    )?
    .with_jwt(bags)
    .with_admin_home_tenants(rig_runtime_core::tokens::admin_home_tenants()?))
}

fn exit_with(message: String) -> ! {
    eprintln!("{message}");
    std::process::exit(1)
}

fn router(state: AppState) -> Router {
    // The versioned API: administrative session lifecycle routes, overlay
    // export/import, token and ticket minting, the token API, the WebSocket
    // routes and the peer modules' public routes, all nested under `/v1`.
    let api = sessions::routes(state.clone())
        .merge(overlay::routes(state.clone()))
        .merge(minting::routes(state.clone()))
        // `/v1/tokens`: administrative, or a JWT acting on itself and its
        // descendants; checked in the handlers.
        .merge(token_routes::routes())
        // A home's own token; checked in the handler.
        .merge(homes::routes())
        .merge(
            Router::new()
                .route("/sessions/{id}/logs/ws", get(ws::logs_ws))
                .route("/sessions/{id}/attach/ws", get(ws::attach_ws))
                .route("/sessions/{id}/shell/ws", get(ws::shell_ws))
                .route("/sessions/{id}/tty/ws", get(ws::tty_ws))
                .route("/sessions/{id}/exec/ws", get(ws::exec_ws)),
        )
        // These peer routes check their own credential: the device code, the
        // durable token, `store:write` or the administrative token.
        .merge(
            Router::new()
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
        );

    let web = web::routes(state.clone());
    let acp = acp_transport::acp_router(state.registry.clone(), state.tokens.clone()).layer(
        middleware::from_fn_with_state(state.clone(), acp_transport::acp_auth),
    );
    Router::new()
        .route("/healthz", get(healthz))
        .route("/.well-known/rig", get(runner::well_known))
        .route("/v1/agents/{agent}/{*route}", post(webhooks::webhook))
        .nest("/v1", api)
        .merge(session_data::routes(state.clone()))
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

#[cfg(test)]
mod listener_tests {
    use super::*;
    use axum::serve::Listener;
    use axum_server::accept::Accept;

    #[tokio::test]
    async fn an_accepted_connection_does_not_hold_back_small_frames() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (accepted, _) = Listener::accept(&mut no_delay(listener)).await;
        assert!(accepted.nodelay().unwrap());
    }

    #[tokio::test]
    async fn an_accepted_tls_connection_does_not_hold_back_small_frames() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _client = tokio::net::TcpStream::connect(addr).await.unwrap();
        // A second descriptor of the accepted socket: the acceptor keeps the first.
        let accepted = listener.accept().await.unwrap().0.into_std().unwrap();
        let socket = accepted.try_clone().unwrap();
        // The option is set before the handshake, so no certificate is needed.
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(rustls::server::ResolvesServerCertUsingSni::new()));
        let acceptor = tls_acceptor(RustlsConfig::from_config(Arc::new(tls)));
        let _handshake = acceptor.accept(tokio::net::TcpStream::from_std(accepted).unwrap(), ());
        assert!(socket.nodelay().unwrap());
    }
}

#[cfg(test)]
mod token_upkeep_tests {
    use super::*;
    use rig_runtime_core::session::SessionRecord;

    fn session(id: &str, status: SessionStatus, jti: Option<&str>) -> SessionRecord {
        SessionRecord {
            id: id.into(),
            status,
            token_jti: jti.map(str::to_string),
            ..SessionRecord::default()
        }
    }

    #[test]
    fn a_failed_session_list_skips_the_token_upkeep() {
        // An empty set here would revoke every session's tokens and prune
        // the chains they need.
        let failed: Result<Vec<SessionRecord>, _> = Err(RigError::new("disk gone"));
        assert!(token_upkeep_sets(failed).is_err());
    }

    #[test]
    fn the_upkeep_keeps_live_and_archived_sessions_and_every_held_chain() {
        let sets = token_upkeep_sets(Ok(vec![
            session("run", SessionStatus::Running, Some("j1")),
            session("arch", SessionStatus::Archived, Some("j2")),
            session("done", SessionStatus::Stopped, Some("j3")),
            session("bare", SessionStatus::Idle, None),
        ]))
        .unwrap();
        let mut live: Vec<_> = sets.live.iter().cloned().collect();
        live.sort();
        assert_eq!(live, ["arch", "bare", "run"]);
        assert_eq!(
            sets.held.into_iter().collect::<Vec<_>>(),
            ["j1", "j2", "j3"]
        );
    }
}

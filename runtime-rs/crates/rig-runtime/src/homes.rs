//! What an entry into a personal home gets beside the usual layout, as far as
//! its agent declares it ([`rig_runtime_core::homes`]): the home token as
//! `RIG_RUNTIME_URL`/`RIG_RUNTIME_TOKEN`, so a program in the home calls the
//! runtime as the home's owner, and the declared artifacts bound read-only.
//! `POST /v1/homes/artifacts/<name>` fetches one version of an artifact.
//!
//! On a root runtime every session has a network of its own, so the pod's
//! loopback is not the session's. There the runtime serves its API on a
//! loopback port inside the home's own network ([`session_url`]): only the
//! home's processes reach it, and they still need a token for every route.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use rig_core::core::error::RigError;
use rig_runtime_core::homes::{self, artifacts::ArtifactCache};
use rig_runtime_core::session::{SessionRecord, SessionStatus};

use crate::AppState;

/// Where this runtime listens: scheme and port (once, at startup).
static RUNTIME: OnceLock<(bool, u16)> = OnceLock::new();

/// Record the scheme and port this runtime listens on.
pub(crate) fn set_runtime_url(plain: bool, port: u16) {
    let _ = RUNTIME.set((plain, port));
}

fn runtime_port() -> (bool, u16) {
    RUNTIME.get().copied().unwrap_or_else(|| {
        let port = rig_core::core::env::var("RIG_RUNTIME_PORT")
            .ok()
            .and_then(|port| port.parse().ok())
            .unwrap_or(7443);
        (true, port)
    })
}

/// The variables an exec or shell into `session` gets for the runtime: none
/// unless it is a home that declares `runtimeAccess`. The home token is minted on the first entry
/// and kept on the record; one that no longer validates (its owner token was
/// replaced, or someone revoked it) is replaced.
pub(crate) fn runtime_env(state: &AppState, session: &SessionRecord) -> Vec<(String, String)> {
    let declared = state.registry.homes().declaration(session);
    if !declared.is_some_and(|home| home.runtime_access) {
        return Vec::new();
    }
    let Some(url) = session_url(state, session) else {
        return Vec::new();
    };
    match home_token(state, &session.id) {
        Some(token) => vec![
            ("RIG_RUNTIME_URL".into(), url),
            ("RIG_RUNTIME_TOKEN".into(), token),
        ],
        None => Vec::new(),
    }
}

/// A runtime API listener inside one home's network.
struct HomeListener {
    /// The network namespace it lives in.
    net_ino: u64,
    port: u16,
}

fn listeners() -> &'static Mutex<HashMap<String, HomeListener>> {
    static ALL: OnceLock<Mutex<HashMap<String, HomeListener>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
}

/// The URL the home's processes reach this runtime at. A runtime that shares
/// its network with sessions (not root) answers its own loopback port. On a
/// root runtime it is a loopback port inside the home's network, served by
/// the runtime until that network goes (the holder ended, so the next one
/// gets a listener of its own).
fn session_url(state: &AppState, session: &SessionRecord) -> Option<String> {
    let (plain, port) = runtime_port();
    if !rig_runtime_core::session_net::enabled() {
        let scheme = if plain { "http" } else { "https" };
        return Some(format!("{scheme}://127.0.0.1:{port}"));
    }
    let fs = session.fs.as_ref()?;
    if let Err(err) = rig_runtime_core::bwrap::ensure_session_namespace(fs, &session.id) {
        tracing::warn!(
            "session {}: no namespace for its runtime URL: {}",
            session.id,
            err.message
        );
        return None;
    }
    let net = rig_runtime_core::session_ns::session_net(&session.id)?;
    let mut all = listeners().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(listener) = all.get(&session.id).filter(|l| l.net_ino == net.ino) {
        return Some(format!("http://127.0.0.1:{}", listener.port));
    }
    // The runtime's own port number when the home has not taken it, else
    // any free one.
    let bound = [port, 0].into_iter().find_map(|port| {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        rig_runtime_core::session_net::listen_in(&session.id, addr)
            .ok()
            .flatten()
    });
    let Some((listener, net_ino)) = bound else {
        tracing::warn!(
            "session {}: cannot listen inside its network for the runtime API",
            session.id
        );
        return None;
    };
    let port = listener.local_addr().ok()?.port();
    let listener = match tokio::net::TcpListener::from_std(listener) {
        Ok(listener) => listener,
        Err(err) => {
            tracing::warn!("session {}: runtime API listener: {err}", session.id);
            return None;
        }
    };
    let id = session.id.clone();
    let app = crate::router(state.clone());
    tokio::spawn(async move {
        let gone = {
            let id = id.clone();
            async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    let current = rig_runtime_core::session_ns::session_net(&id);
                    if current.is_none_or(|net| net.ino != net_ino) {
                        break;
                    }
                }
            }
        };
        if let Err(err) = axum::serve(listener, app)
            .with_graceful_shutdown(gone)
            .await
        {
            tracing::warn!("session {id}: runtime API listener stopped: {err}");
        }
        let mut all = listeners().lock().unwrap_or_else(|e| e.into_inner());
        if all.get(&id).is_some_and(|l| l.net_ino == net_ino) {
            all.remove(&id);
        }
    });
    all.insert(session.id.clone(), HomeListener { net_ino, port });
    Some(format!("http://127.0.0.1:{port}"))
}

pub(crate) fn home_token(state: &AppState, id: &str) -> Option<String> {
    // One mint per home at a time: two first logins must not each keep one.
    static MINTING: Mutex<()> = Mutex::new(());
    let _minting = MINTING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let record = state.registry.get(id).ok()??;
    if let Some(token) = &record.home_token {
        if state.tokens.validate(token).is_some() {
            return Some(token.clone());
        }
    }
    let bags = state.tokens.jwt()?;
    let owner = homes::home_owner(&record);
    let label = format!("{} home {}", record.agent, record.address());
    let minted = match bags.mint_delegate(&owner, &label) {
        Ok(minted) => minted,
        Err(err) => {
            tracing::warn!("session {id}: no home token: {}", err.message());
            return None;
        }
    };
    // An opaque owner revoked since: the token would not validate.
    state.tokens.validate(&minted.token)?;
    if let Err(err) = state
        .registry
        .set_home_token(id, &minted.token, &minted.jti)
    {
        tracing::warn!("session {id}: cannot keep its home token: {}", err.message);
        return None;
    }
    // The token it replaces does not validate; make sure it never does again.
    revoke_home_token(state, &record);
    Some(minted.token)
}

/// Revoke `session`'s home token, when it has one: the home is gone.
pub(crate) fn revoke_home_token(state: &AppState, session: &SessionRecord) {
    let (Some(jti), Some(bags)) = (&session.home_token_jti, state.tokens.jwt()) else {
        return;
    };
    let admin = rig_runtime_core::tokens::Token::administrative();
    if let Err(err) = bags.revoke(&admin, jti) {
        tracing::debug!(
            "session {}: cannot revoke its home token: {}",
            session.id,
            err.message()
        );
    }
}

/// Whether `home` should start over on its agent's current image before the
/// next process enters it: at once when it cannot be used as it is
/// ([`homes::must_start_over`]), otherwise when there is a new image and nothing
/// runs in it.
pub(crate) async fn is_outdated(state: &AppState, home: &SessionRecord) -> bool {
    if home.status == SessionStatus::Failed {
        return true;
    }
    let must = homes::must_start_over(state.registry.homes(), home);
    let unused = || {
        matches!(
            home.status,
            SessionStatus::Running
                | SessionStatus::Idle
                | SessionStatus::Stopped
                | SessionStatus::Suspended
                | SessionStatus::Archived
        ) && !rig_runtime_core::session_ns::has_session_namespace(&home.id)
    };
    // Looking for the image takes a while: something may have entered since.
    (must || unused()) && state.registry.home_image_changed(home).await && (must || unused())
}

/// Start `home` over on its agent's current image. The answer is still
/// `creating`; so it is when another caller is doing it already.
pub(crate) async fn update(
    state: &AppState,
    home: &SessionRecord,
) -> Result<SessionRecord, RigError> {
    match state.registry.update_home(&home.id).await {
        Ok((record, spec)) => {
            let registry = state.registry.clone();
            tokio::spawn(async move { registry.run_create(spec).await });
            Ok(record)
        }
        Err(err) => match state.registry.get(&home.id) {
            Ok(Some(home)) if home.status == SessionStatus::Creating => Ok(home),
            _ => Err(RigError::new(format!(
                "cannot update {}: {}",
                home.address(),
                err.message
            ))),
        },
    }
}

/// `(host, guest)` mounts an entry into a home gets on top of a session's.
#[derive(Debug, Default)]
pub(crate) struct EntryBinds {
    /// The declared artifacts.
    pub read_only: Vec<(String, String)>,
    /// The session view, which changes while the entry runs.
    pub live: Vec<(String, String)>,
}

/// What an entry into `session` gets: what a home declares, nothing for any
/// other session.
pub(crate) fn entry_binds(state: &AppState, session: &SessionRecord) -> EntryBinds {
    let Some(home) = state.registry.homes().declaration(session) else {
        return EntryBinds::default();
    };
    EntryBinds {
        read_only: ArtifactCache::of(&state.data_dir).binds(&home.artifacts),
        live: home
            .session_view
            .then(|| crate::session_view::entry_bind(session))
            .flatten()
            .into_iter()
            .collect(),
    }
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/homes/artifacts/{name}", post(fetch_artifact))
}

#[derive(serde::Deserialize)]
struct FetchArtifact {
    version: String,
}

/// `POST /v1/homes/artifacts/{name}` `{ "version": "1.2.3" }`: make that
/// version of an artifact the caller's home declares present, and answer
/// `{ "path" }`, where the home sees it. Only a home's own token may ask.
async fn fetch_artifact(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(request): Json<FetchArtifact>,
) -> Response {
    let Some(token) = crate::auth::authenticate(&state, &headers) else {
        return crate::reject::unauthorized();
    };
    let home = match state.registry.list() {
        Ok(sessions) => sessions
            .into_iter()
            .find(|session| homes::is_own_home_token(&token, session)),
        Err(err) => return crate::reject::internal(err),
    };
    let Some(home) = home else {
        return crate::reject::unauthorized();
    };
    let source = state
        .registry
        .homes()
        .declaration(&home)
        .and_then(|declared| declared.artifacts.get(&name).cloned());
    let Some(source) = source else {
        return crate::reject::not_found("artifact", &name);
    };
    // A task of its own: a caller that gives up does not stop the fill others
    // may be waiting for.
    let cache = ArtifactCache::of(&state.data_dir);
    let fill =
        tokio::spawn(async move { cache.ensure(&name, &source, &request.version).await }).await;
    match fill {
        Ok(Ok(path)) => Json(serde_json::json!({ "path": path })).into_response(),
        Ok(Err(err)) => {
            tracing::warn!("home {}: {}", home.address(), err.message);
            (StatusCode::BAD_GATEWAY, format!("{}\n", err.message)).into_response()
        }
        Err(err) => crate::reject::internal(RigError::new(format!("the fetch stopped: {err}"))),
    }
}

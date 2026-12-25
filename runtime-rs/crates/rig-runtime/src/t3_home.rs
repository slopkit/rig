//! What an entry into a `t3-env` home session gets beside the usual layout:
//! the home token as `RIG_RUNTIME_URL`/`RIG_RUNTIME_TOKEN`, so T3's `rig acp`
//! calls the runtime as the home's owner, and the runner's T3 server cache
//! bound read-only at the launcher's path
//! (`docs/superpowers/specs/2026-12-23-hosted-t3-environment-design.md`,
//! sections 4 and 7).
//!
//! On a root runtime every session has a network of its own, so the pod's
//! loopback is not the session's. There the runtime serves its API on a
//! loopback port inside the home's own network ([`session_url`]): only the
//! home's processes reach it, and they still need a token for every route.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use rig_runtime_core::session::SessionRecord;
use rig_runtime_core::t3;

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
/// unless it is a `t3-env` home. The home token is minted on the first entry
/// and kept on the record; one that no longer validates (its owner token was
/// replaced, or someone revoked it) is replaced.
pub(crate) fn runtime_env(state: &AppState, session: &SessionRecord) -> Vec<(String, String)> {
    if !t3::is_t3_env(&session.agent) {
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

fn home_token(state: &AppState, id: &str) -> Option<String> {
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
    let owner = t3::home_owner(&record);
    let label = format!("t3-env home {}", record.address());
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

/// The read-only binds an entry into `session` gets: the complete T3 cache
/// versions for a `t3-env` session, none for any other.
pub(crate) fn entry_binds(state: &AppState, session: &SessionRecord) -> Vec<(String, String)> {
    if !t3::is_t3_env(&session.agent) {
        return Vec::new();
    }
    t3::cache::T3Cache::of(&state.data_dir).binds()
}

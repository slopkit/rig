//! The built-in SSH server (`RIG_SSH_LISTEN`, opt-in).
//!
//! It exists so a runner needs no sshd and no `rig` on a host PATH: the host
//! key is the runner identity (the same key `/.well-known/rig` names), a client
//! logs in with an SSH public key bound to one of its durable tokens
//! (`POST /v1/ssh-keys`), and every channel carries that token's scopes and
//! nothing more.
//!
//! - The `rig-api` subsystem is the runtime's HTTP API over the channel. That
//!   is what `rig … --runtime ssh://host:port` speaks after its probe finds it.
//!   It ignores the username, because `ssh -s host rig-api` sends the local
//!   account's name.
//! - `exec` and `shell` run inside the session the username names: a session
//!   id or name, else an agent the runner knows, which gets a session named
//!   after it the way `rig run <agent>` does. `rig` (or no name) addresses the
//!   runner itself and only answers with usage.
//! - `direct-tcpip` connects to a loopback port of the addressed session: its
//!   own network's on a root runtime, and on a runtime that shares its
//!   network with sessions only a port the session's processes listen on.
//! - A username the operator mapped (`RIG_HOME_LOGINS`) addresses the caller's
//!   personal home ([`rig_runtime_core::homes`]), created on the first login.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Router;
use futures_util::future::BoxFuture;
use russh::server::{Auth, Handler, Msg, Session};
use russh::{Channel, ChannelId};
use tokio::sync::watch;

use crate::cut_stream::Cutter;
use crate::session_listeners;
use crate::ws;
use crate::AppState;

mod address;
mod channel;
mod login;
#[cfg(test)]
mod test_support;

use channel::{Mode, Pending};
use login::{AbortOnDrop, Login};

/// Have every connection check its login now: a token was revoked or replaced.
pub(crate) fn recheck_logins() {
    login::recheck_logins();
}

/// The subsystem a client asks for to reach the API.
pub(crate) const API_SUBSYSTEM: &str = "rig-api";

/// Finds the agent a username names: the value a session is created from.
type AgentLookup =
    Arc<dyn Fn(AppState, String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// What a server needs beyond the runtime's state.
#[derive(Clone)]
pub(crate) struct Options {
    /// The shell inside the session root (`RIG_ATTACH_SHELL`, else `/bin/bash`).
    shell: String,
    agents: AgentLookup,
    serves: ServesLookup,
}

impl Options {
    fn from_env() -> Self {
        Self {
            shell: ws::session_shell(),
            agents: Arc::new(|state, name| Box::pin(async move { catalog_agent(&state, &name) })),
            serves: Arc::new(session_listeners::session_serves),
        }
    }
}

/// Whether the session with this home listens for a loopback address and
/// port ([`session_listeners::session_serves`]). Blocking: it reads `/proc`.
type ServesLookup = Arc<dyn Fn(&str, IpAddr, u16) -> bool + Send + Sync>;

/// The agent of the runner's ACP catalog (the agents an editor's model
/// picker offers) that `name` names, by its name or its ref.
fn catalog_agent(state: &AppState, name: &str) -> Option<String> {
    state
        .registry
        .acp_catalog()
        .into_iter()
        .find(|agent| {
            agent.name == name || rig_runtime_core::acp_catalog::same_agent(&agent.value, name)
        })
        .map(|agent| agent.value)
}

/// Listen on `addr` until the process exits.
pub(crate) async fn serve(addr: String, state: AppState, app: Router) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    tracing::info!("ssh listening on {addr}");
    login::serve_on(listener, state, app, Options::from_env()).await
}

#[derive(Clone)]
struct RigSsh {
    state: AppState,
    app: Router,
    options: Arc<Options>,
}

impl RigSsh {
    fn connection(&self, cutter: Cutter) -> Connection {
        Connection {
            state: self.state.clone(),
            app: self.app.clone(),
            options: self.options.clone(),
            login: None,
            cutter: Some(cutter),
            _guard: None,
            user: String::new(),
            channels: Arc::default(),
            minted: Arc::default(),
            ended: watch::channel(false).0,
            _home: None,
        }
    }
}

struct Connection {
    state: AppState,
    app: Router,
    options: Arc<Options>,
    /// What the client logged in as.
    login: Option<Login>,
    /// Ends the connection whatever the client does.
    cutter: Option<Cutter>,
    /// Does that when the login no longer holds.
    _guard: Option<AbortOnDrop>,
    /// The username it logged in with: the session or agent it addresses.
    user: String,
    channels: Arc<Mutex<HashMap<ChannelId, Pending>>>,
    /// In-memory tokens handed to this connection's API channels.
    minted: Arc<Mutex<Vec<String>>>,
    /// `true` once the login no longer holds: the connection's channels end.
    ended: watch::Sender<bool>,
    /// Keeps the home this connection logged in to in use.
    _home: Option<crate::home_service::Connected>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        login::revoke_minted(&self.state, &self.minted);
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Handler for Connection {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        key: &russh::keys::PublicKey,
    ) -> Result<Auth, Self::Error> {
        Ok(login::auth_publickey_offered(&self.state, key))
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: &russh::keys::PublicKey,
    ) -> Result<Auth, Self::Error> {
        Ok(login::auth_publickey(self, user, key))
    }

    async fn auth_succeeded(&mut self, session: &mut Session) -> Result<(), Self::Error> {
        login::auth_succeeded(self, session);
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        Ok(channel::open_session(self, channel))
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        channel::close(self, channel)
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        channel::pty_request(self, channel, term, col_width, row_height, session)
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        variable_name: &str,
        variable_value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        channel::env_request(self, channel, variable_name, variable_value, session)
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        login::subsystem(self, id, name, session).await
    }

    async fn shell_request(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        channel::start(self, id, Mode::Shell, session)
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        channel::start(self, id, Mode::Exec(command), session)
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        Ok(address::open_forward(self, channel, host_to_connect, port_to_connect).await)
    }
}

/// What `/.well-known/rig` advertises: `RIG_SSH_PUBLIC`, else the listen port
/// on the public host (or on no host, for the client to fill in).
pub(crate) fn advertised() -> Option<String> {
    if let Ok(public) = rig_core::core::env::var("RIG_SSH_PUBLIC") {
        if !public.is_empty() {
            return Some(public);
        }
    }
    let listen = rig_core::core::env::var("RIG_SSH_LISTEN")
        .ok()
        .filter(|v| !v.is_empty())?;
    let port = listen.rsplit(':').next()?.to_string();
    let host = rig_core::core::env::var("RIG_PUBLIC_URL")
        .ok()
        .and_then(|url| url::Url::parse(&url).ok())
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    Some(format!("{host}:{port}"))
}

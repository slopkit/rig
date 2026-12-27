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
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::http::{header, HeaderValue};
use axum::middleware::{self, Next};
use axum::Router;
use futures_util::future::BoxFuture;
use rig_runtime_core::homes;
use rig_runtime_core::session::{SessionRecord, SessionSpec, SessionStatus};
use rig_runtime_core::tokens::{scope, Token};
use russh::server::{Auth, Handler, Msg, Session};
use russh::{Channel, ChannelId, ChannelMsg, ChannelWriteHalf};
use tokio::sync::{mpsc, watch};

use crate::cut_stream::{CutStream, Cutter};
use crate::session_listeners;
use crate::ws::{self, PtyProcess};
use crate::AppState;

/// The subsystem a client asks for to reach the API.
pub(crate) const API_SUBSYSTEM: &str = "rig-api";

/// Usernames that address the runner rather than a session.
const RUNNER_USERS: [&str; 2] = ["", "rig"];

/// How long a channel waits for a `creating` session to settle.
const SETTLE_TIMEOUT_MS: u64 = 15 * 60 * 1000;

/// How long a command's output may stay quiet after it exited before the
/// channel closes. A background process that inherited stdout would otherwise
/// hold the channel open for as long as it runs.
const OUTPUT_GRACE: Duration = Duration::from_millis(250);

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
    serve_on(listener, state, app, Options::from_env()).await
}

async fn serve_on(
    listener: tokio::net::TcpListener,
    state: AppState,
    app: Router,
    options: Options,
) -> Result<(), String> {
    let pem = state
        .registry
        .identity()
        .private_key()
        .to_openssh(ssh_key::LineEnding::LF)
        .map_err(|e| e.to_string())?;
    let host_key = russh::keys::PrivateKey::from_openssh(pem.as_bytes())
        .map_err(|e| format!("the runner key is not a usable SSH host key: {e}"))?;
    let config = russh::server::Config {
        keys: vec![host_key],
        methods: russh::MethodSet::from(&[russh::MethodKind::PublicKey][..]),
        auth_rejection_time: Duration::from_millis(500),
        auth_rejection_time_initial: Some(Duration::ZERO),
        keepalive_interval: Some(Duration::from_secs(30)),
        inactivity_timeout: None,
        nodelay: true,
        ..Default::default()
    };
    let config = Arc::new(config);
    let server = RigSsh {
        state,
        app,
        options: Arc::new(options),
    };
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _peer)) => stream,
            Err(err) => {
                // One connection's trouble, or no descriptors left for now.
                tracing::warn!("ssh: cannot accept a connection: {err}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let (config, server) = (config.clone(), server.clone());
        tokio::spawn(async move {
            let _ = stream.set_nodelay(true);
            let (stream, cutter) = CutStream::new(stream);
            // An error is the client's: a scanner, or one that hung up.
            match russh::server::run_stream(config, stream, server.connection(cutter)).await {
                Ok(session) => {
                    if let Err(err) = session.await {
                        tracing::debug!("ssh connection ended: {err}");
                    }
                }
                Err(err) => tracing::debug!("ssh connection refused: {err}"),
            }
        });
    }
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

/// The terminal a `pty-req` asked for.
#[derive(Debug, Clone)]
struct Terminal {
    term: String,
    cols: u16,
    rows: u16,
}

/// A session channel that has not started anything yet.
struct Pending {
    channel: Channel<Msg>,
    terminal: Option<Terminal>,
    env: Vec<(String, String)>,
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
        revoke_minted(&self.state, &self.minted);
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Settles once the login no longer holds, and never when the client just left.
async fn revoked(ended: &watch::Receiver<bool>) {
    if ended.clone().wait_for(|ended| *ended).await.is_err() {
        std::future::pending().await
    }
}

/// Copy between a channel and `other` until both are done or the login no longer
/// holds. The connection waits for whoever holds a full channel, so nothing else
/// may hold this one.
async fn carry<S>(channel: Channel<Msg>, mut other: S, ended: watch::Receiver<bool>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut channel = channel.into_stream();
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut channel, &mut other) => {}
        () = revoked(&ended) => {}
    }
}

fn revoke_minted(state: &AppState, minted: &Mutex<Vec<String>>) {
    for secret in locked(minted).drain(..) {
        state.tokens.revoke(&secret);
    }
}

/// A key and the token it logged in as.
#[derive(Clone)]
struct Login {
    key: String,
    token: Token,
}

impl Login {
    /// What `key` logs in as now.
    fn of(state: &AppState, key: &russh::keys::PublicKey) -> Option<Self> {
        let key = key.to_openssh().ok()?;
        let token = state.tokens.ssh_key_token(&key)?;
        Some(Self { key, token })
    }

    /// The token as it is now. `None` once it was revoked or replaced, has
    /// expired or lost the key.
    fn current(&self, state: &AppState) -> Option<Token> {
        let who = |token: &Token| {
            (
                token.jti.clone(),
                token.opaque_id.clone(),
                token.session_id.clone(),
            )
        };
        state
            .tokens
            .ssh_key_token(&self.key)
            .filter(|token| who(token) == who(&self.token))
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// How often a connection checks its login without being told to: a token
/// expires on its own.
const RECHECK: Duration = Duration::from_secs(30);
/// What a `rig-api` channel holds of either direction.
const API_BUFFER: usize = 64 * 1024;
/// How long a client that is told to leave may take.
const LEAVE: Duration = Duration::from_secs(2);

static TOKENS_CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Have every connection check its login now: a token was revoked or replaced.
pub(crate) fn recheck_logins() {
    TOKENS_CHANGED.notify_waiters();
}

impl Connection {
    /// The token of this connection, looked up again: a channel opened after a
    /// revocation gets nothing, even before the connection ends.
    fn token(&self) -> Option<Token> {
        self.login.as_ref()?.current(&self.state)
    }

    /// Start `mode` on channel `id` in the background: finding (or creating)
    /// the session can take as long as a pull, and the connection's other
    /// channels must keep moving meanwhile.
    fn start(
        &mut self,
        id: ChannelId,
        mode: Mode,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        let (Some(token), Some(pending)) = (self.token(), locked(&self.channels).remove(&id))
        else {
            session.channel_failure(id)?;
            return Ok(());
        };
        session.channel_success(id)?;
        let job = Job {
            state: self.state.clone(),
            options: self.options.clone(),
            token,
            login: self.login.clone(),
            ended: self.ended.subscribe(),
            user: self.user.clone(),
            mode,
            terminal: pending.terminal,
            env: pending.env,
        };
        tokio::spawn(job.run(pending.channel));
        Ok(())
    }

    /// A forward takes the authority of a command in the session
    /// ([`ws::may_enter`]). Without a session in the username only the
    /// administrative token forwards, to the runtime's own loopback.
    fn may_forward(&self, token: &Token) -> Forward {
        let admin = token.is_administrative();
        let fallback = if admin {
            Forward::Runtime
        } else {
            Forward::Refused
        };
        if RUNNER_USERS.contains(&self.user.as_str()) {
            return fallback;
        }
        match reached(&self.state, &self.user, token) {
            Ok(Some(session)) if admin => Forward::Session {
                session: Box::new(session),
                served_only: false,
            },
            Ok(Some(session)) if ws::may_enter(token, &session) => Forward::Session {
                session: Box::new(session),
                // A session with a network of its own has a loopback of its
                // own; on a shared one the port must be this session's.
                served_only: !rig_runtime_core::session_net::enabled(),
            },
            Ok(None) => fallback,
            _ => Forward::Refused,
        }
    }
}

/// Where a forward may go.
enum Forward {
    /// The runtime's own loopback: the administrative token naming no session.
    Runtime,
    /// The loopback `session` sees. With `served_only` (sessions share the
    /// runtime's network, a runtime that is not root), only the ports the
    /// session's own processes listen on
    /// ([`session_listeners::session_serves`]): another holder's server on the
    /// shared loopback is not this session's.
    Session {
        session: Box<SessionRecord>,
        served_only: bool,
    },
    Refused,
}

/// The session name `user` addresses for `token`: the user itself, or for a
/// home login ([`homes::HomeLogins`]) the token's home. `None` when such a
/// login has no home (a session-bound token).
fn target(state: &AppState, user: &str, token: &Token) -> Option<String> {
    if state.registry.homes().agent(user).is_none() {
        return Some(user.to_string());
    }
    token.owner_id().map(|owner| homes::home_name(user, &owner))
}

/// The session `user` addresses for `token`: the one it names, or for a home
/// login the token's own home and nothing else that has its name.
fn reached(state: &AppState, user: &str, token: &Token) -> Result<Option<SessionRecord>, String> {
    let Some(name) = target(state, user, token) else {
        return Ok(None);
    };
    let session = addressed(state, &name)?;
    let homes = state.registry.homes();
    match session {
        Some(session) if homes.agent(user).is_some() && !homes.owns(token, &session) => {
            Err(format!(
                "session {name} is not a {user} home of this key's token; ask who runs this \
                 runner to rename or delete it"
            ))
        }
        session => Ok(session),
    }
}

/// The session `user` names, by id or name. One that has no agent yet
/// (`unbound`) has no root to enter, so it does not count.
fn addressed(state: &AppState, user: &str) -> Result<Option<SessionRecord>, String> {
    Ok(state
        .registry
        .resolve(user)
        .map_err(|err| err.message)?
        .filter(|session| session.status != SessionStatus::Unbound))
}

impl Handler for Connection {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        key: &russh::keys::PublicKey,
    ) -> Result<Auth, Self::Error> {
        Ok(match Login::of(&self.state, key) {
            Some(_) => Auth::Accept,
            None => Auth::reject(),
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: &russh::keys::PublicKey,
    ) -> Result<Auth, Self::Error> {
        // Ownership of the key is proven by now; look it up again in case the
        // token was revoked between the offer and the signature.
        self.login = Login::of(&self.state, key);
        self.user = user.to_string();
        self._home = self
            .login
            .as_ref()
            .map(|login| &login.token)
            .filter(|_| self.state.registry.homes().agent(user).is_some())
            .and_then(|token| target(&self.state, user, token))
            .map(|home| crate::home_service::connected(&self.state, home));
        Ok(match self.login {
            Some(_) => Auth::Accept,
            None => Auth::reject(),
        })
    }

    async fn auth_succeeded(&mut self, session: &mut Session) -> Result<(), Self::Error> {
        let Some(login) = self.login.clone() else {
            return Ok(());
        };
        let (state, handle) = (self.state.clone(), session.handle());
        let (minted, ended) = (self.minted.clone(), self.ended.clone());
        let channels = self.channels.clone();
        let cutter = self.cutter.take();
        self._guard = Some(AbortOnDrop(tokio::spawn(async move {
            loop {
                let changed = TOKENS_CHANGED.notified();
                if login.current(&state).is_none() {
                    let why = "the key's token was revoked, replaced or has expired";
                    revoke_minted(&state, &minted);
                    // Every channel goes: the connection waits for one that is
                    // full, and then neither leaves nor notices the cut.
                    let _ = ended.send_replace(true);
                    locked(&channels).clear();
                    // The client may ignore this, or never let it be sent.
                    let reason = russh::Disconnect::ByApplication;
                    let leave = handle.disconnect(reason, why.to_string(), "en".to_string());
                    let _ = tokio::time::timeout(LEAVE, leave).await;
                    tokio::time::sleep(LEAVE).await;
                    if let Some(cutter) = cutter {
                        cutter.cut();
                    }
                    return;
                }
                tokio::select! {
                    () = changed => {}
                    () = tokio::time::sleep(RECHECK) => {}
                }
            }
        })));
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        if self.token().is_none() {
            return Ok(false);
        }
        locked(&self.channels).insert(
            channel.id(),
            Pending {
                channel,
                terminal: None,
                env: Vec::new(),
            },
        );
        Ok(true)
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        locked(&self.channels).remove(&channel);
        Ok(())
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
        match locked(&self.channels).get_mut(&channel) {
            Some(pending) => {
                pending.terminal = Some(Terminal {
                    term: term.to_string(),
                    cols: dimension(col_width, 80),
                    rows: dimension(row_height, 24),
                });
                session.channel_success(channel)?;
            }
            None => session.channel_failure(channel)?,
        }
        Ok(())
    }

    /// Only the locale crosses over (OpenSSH's default `SendEnv`); anything
    /// else could steer the sandbox entry.
    async fn env_request(
        &mut self,
        channel: ChannelId,
        variable_name: &str,
        variable_value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let locale = variable_name == "LANG" || variable_name.starts_with("LC_");
        match locked(&self.channels).get_mut(&channel) {
            Some(pending) if locale => {
                pending
                    .env
                    .push((variable_name.to_string(), variable_value.to_string()));
                session.channel_success(channel)?;
            }
            _ => session.channel_failure(channel)?,
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let (Some(token), true) = (self.token(), name == API_SUBSYSTEM) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        let Some(pending) = locked(&self.channels).remove(&id) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        // The whole grant: a JWT's `agents` and the sessions it owns hold over
        // the API exactly as over its own bearer.
        let minted = self.state.tokens.mint_grant(&token);
        locked(&self.minted).push(minted.token.clone());
        session.channel_success(id)?;
        let app = with_bearer(self.app.clone(), &minted.token);
        // A request's handler may keep its end for as long as it likes.
        let (near, far) = tokio::io::duplex(API_BUFFER);
        tokio::spawn(carry(pending.channel, far, self.ended.subscribe()));
        tokio::spawn(async move {
            let io = hyper_util::rt::TokioIo::new(near);
            let service = hyper_util::service::TowerToHyperService::new(app);
            if let Err(err) = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .with_upgrades()
                .await
            {
                tracing::debug!("ssh api channel ended: {err}");
            }
        });
        Ok(())
    }

    async fn shell_request(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.start(id, Mode::Shell, session)
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        self.start(id, Mode::Exec(command), session)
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
        let Some(token) = self.token() else {
            return Ok(false);
        };
        let (Some(ip), Ok(port)) = (loopback(host_to_connect), u16::try_from(port_to_connect))
        else {
            tracing::info!(
                "ssh: refused a forward to {host_to_connect}:{port_to_connect}: only loopback ports"
            );
            return Ok(false);
        };
        let session = match self.may_forward(&token) {
            Forward::Runtime => None,
            Forward::Session {
                session,
                served_only,
            } => {
                if served_only {
                    let serves = self.options.serves.clone();
                    let home = session
                        .fs
                        .as_ref()
                        .map(|fs| fs.home_dir.clone())
                        .unwrap_or_default();
                    let served = tokio::task::spawn_blocking(move || serves(&home, ip, port))
                        .await
                        .unwrap_or(false);
                    if !served {
                        // The client sees only "administratively prohibited":
                        // russh sends its own reason when the handler declines.
                        tracing::info!(
                            "ssh: refused a forward to {host_to_connect}:{port_to_connect} as {}: \
                             port {port} is not served by this session",
                            self.user
                        );
                        return Ok(false);
                    }
                }
                Some(*session)
            }
            Forward::Refused => {
                tracing::info!(
                    "ssh: refused a forward to {host_to_connect}:{port_to_connect} as {}: not permitted",
                    self.user
                );
                return Ok(false);
            }
        };
        // The forward lands in the addressed session's network: its loopback
        // is the session's, not the runtime's. Only an operator token that
        // names no session reaches the runtime's own.
        let stream = rig_runtime_core::session_net::connect(
            session.as_ref().map(|session| session.id.as_str()),
            std::net::SocketAddr::new(ip, port),
            Duration::from_secs(10),
        )
        .await;
        let stream = match stream {
            Ok(stream) => stream,
            Err(err) => {
                tracing::info!("ssh: forward to {host_to_connect}:{port_to_connect} failed: {err}");
                return Ok(false);
            }
        };
        tokio::spawn(carry(channel, stream, self.ended.subscribe()));
        Ok(true)
    }
}

/// The loopback address `host` names, if it names one.
fn loopback(host: &str) -> Option<IpAddr> {
    if host.eq_ignore_ascii_case("localhost") {
        return Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    let ip: IpAddr = bare.parse().ok()?;
    ip.to_canonical().is_loopback().then_some(ip)
}

/// A terminal dimension from the wire, `fallback` when the client sent none.
fn dimension(value: u32, fallback: u16) -> u16 {
    match u16::try_from(value) {
        Ok(0) => fallback,
        Ok(value) => value,
        Err(_) => u16::MAX,
    }
}

/// What a session channel runs.
#[derive(Debug, Clone)]
enum Mode {
    /// The client's command line, through the session shell (`$SHELL -c`).
    Exec(String),
    /// The session shell: interactive under a PTY, else reading stdin.
    Shell,
}

/// What the client sends once the channel runs.
enum Input {
    Data(Vec<u8>),
    Eof,
    Resize(u16, u16),
}

/// Why a channel did not run its command: printed on stderr, then `code` is
/// the exit status.
struct Refusal {
    code: u32,
    message: String,
}

impl Refusal {
    fn usage(unknown: Option<&str>) -> Self {
        let mut message = match unknown {
            Some(name) => format!("rig: no session or agent named '{name}' on this runner\n"),
            None => String::new(),
        };
        message.push_str(
            "This is a rig runner. Log in as a session or an agent:\n\
             \x20 ssh <session>@<host> -p <port>            a shell in the session\n\
             \x20 ssh <session>@<host> -p <port> <command>  run a command there\n\
             \x20 ssh <agent>@<host> -p <port>              start or reuse that agent's session\n\
             or use it from rig: `rig session list --runtime ssh://<host>:<port>`\n",
        );
        Self { code: 2, message }
    }

    fn failed(message: impl Into<String>) -> Self {
        let mut message = message.into();
        if !message.ends_with('\n') {
            message.push('\n');
        }
        Self {
            code: 1,
            message: format!("rig: {message}"),
        }
    }
}

/// One `exec` or `shell` request, from finding its session to its exit status.
struct Job {
    state: AppState,
    options: Arc<Options>,
    token: Token,
    login: Option<Login>,
    /// Turns `true` when the login no longer holds.
    ended: watch::Receiver<bool>,
    user: String,
    mode: Mode,
    terminal: Option<Terminal>,
    env: Vec<(String, String)>,
}

/// The client's end of a channel that runs something.
struct Writer {
    channel: ChannelWriteHalf<Msg>,
    ended: watch::Receiver<bool>,
}

impl Writer {
    /// Write to stream `stream` (0 data, 1 stderr), as fast as the client reads.
    /// `false` when nobody will: the login no longer holds, or the client left.
    async fn send(&self, stream: u32, data: &[u8]) -> bool {
        let write = async {
            match stream {
                0 => self.channel.data(data).await,
                ext => self.channel.extended_data(ext, data).await,
            }
        };
        let mut ended = self.ended.clone();
        tokio::select! {
            sent = write => sent.is_ok(),
            // Ends also with the connection, which wakes no writer.
            _ = ended.wait_for(|ended| *ended) => false,
        }
    }
}

impl Job {
    async fn run(self, channel: Channel<Msg>) {
        let (mut read, write) = channel.split();
        let write = Writer {
            channel: write,
            ended: self.ended.clone(),
        };
        // Drain the channel from the start: the connection stalls while one
        // channel's queue is full, and a client may send its whole stdin
        // before the session is ready.
        let (input_tx, mut input) = mpsc::unbounded_channel::<Input>();
        let ended = self.ended.clone();
        let forward = tokio::spawn(async move {
            loop {
                // A login that ended closes the input, which ends the command.
                let message = tokio::select! {
                    message = read.wait() => message,
                    () = revoked(&ended) => None,
                };
                let Some(message) = message else { break };
                let item = match message {
                    ChannelMsg::Data { data } => Input::Data(data.to_vec()),
                    ChannelMsg::Eof => Input::Eof,
                    ChannelMsg::WindowChange {
                        col_width,
                        row_height,
                        ..
                    } => Input::Resize(dimension(col_width, 80), dimension(row_height, 24)),
                    ChannelMsg::Close => break,
                    _ => continue,
                };
                if input_tx.send(item).is_err() {
                    break;
                }
            }
        });
        let prepared = match self.prepare(&write).await {
            // Preparing can take minutes.
            Ok(session) => self.still_valid().map(|()| session),
            refused => refused,
        };
        let code = match prepared {
            Ok(session) => self.execute(&session, &write, &mut input).await,
            Err(refusal) => {
                self.stderr(&write, &refusal.message).await;
                refusal.code
            }
        };
        let _ = write.channel.exit_status(code).await;
        let _ = write.channel.eof().await;
        let _ = write.channel.close().await;
        forward.abort();
    }

    /// Refuse to go on for a token that was revoked meanwhile.
    fn still_valid(&self) -> Result<(), Refusal> {
        match self.login.as_ref().and_then(|l| l.current(&self.state)) {
            Some(_) => Ok(()),
            None => Err(Refusal::failed("this key's token is no longer valid")),
        }
    }

    /// Text for the client's stderr; a terminal needs carriage returns.
    async fn stderr(&self, write: &Writer, text: &str) {
        let text = if self.terminal.is_some() {
            text.replace('\n', "\r\n")
        } else {
            text.to_string()
        };
        write.send(1, text.as_bytes()).await;
    }

    async fn progress(&self, write: &Writer, line: &str) {
        self.stderr(write, &format!("{line}\n")).await;
    }

    /// The session the username names, live and authorized: created from
    /// an agent, resumed, or waited for as `rig run` would.
    async fn prepare(&self, write: &Writer) -> Result<SessionRecord, Refusal> {
        if RUNNER_USERS.contains(&self.user.as_str()) {
            return Err(Refusal::usage(None));
        }
        if let Some(agent) = self.state.registry.homes().agent(&self.user) {
            return self.home(agent.to_string(), write).await;
        }
        match addressed(&self.state, &self.user).map_err(Refusal::failed)? {
            Some(session) => {
                self.authorize(&session)?;
                // A key bound to the JWT that created the session carries its
                // bag key: reseal, as the JWT's own request would.
                if let Err(err) =
                    self.state
                        .registry
                        .reseal_from(&self.state.tokens, &self.token, &session.id)
                {
                    tracing::warn!(
                        "session {}: cannot reseal its token bag: {}",
                        session.id,
                        err.message
                    );
                }
                self.ready(session, write).await
            }
            None => {
                let session = self.create(write).await?;
                self.ready(session, write).await
            }
        }
    }

    /// The caller's home behind the login name, running `agent`: created as an
    /// agent login creates its session when it does not exist yet, and started
    /// over when its agent has a new image and nothing runs in it.
    async fn home(&self, agent: String, write: &Writer) -> Result<SessionRecord, Refusal> {
        let Some(owner) = self.token.owner_id() else {
            return Err(Refusal::failed(
                "permission denied: this key's token is bound to one session and cannot own \
                 a home; bind the key to a runner token (`rig runner add`)",
            ));
        };
        if !self.token.admits_agent(&agent) {
            return Err(Refusal::failed(format!(
                "permission denied: this token's `agents` claim does not name {agent}, so it \
                 cannot open a {} home",
                self.user
            )));
        }
        let name = homes::home_name(&self.user, &owner);
        let session =
            match reached(&self.state, &self.user, &self.token).map_err(Refusal::failed)? {
                Some(session) => {
                    self.authorize(&session)?;
                    if let Err(err) = self.state.registry.reseal_from(
                        &self.state.tokens,
                        &self.token,
                        &session.id,
                    ) {
                        tracing::warn!(
                            "session {}: cannot reseal its token bag: {}",
                            session.id,
                            err.message
                        );
                    }
                    self.current(session, write).await?
                }
                None => self.create_as(write, agent, name).await?,
            };
        self.ready(session, write).await
    }

    /// `home` on its agent's current image. A home outlives many versions of
    /// its layers; it takes a new one while nothing runs in it, and at once
    /// when it cannot be used as it is ([`homes::must_start_over`]).
    async fn current(&self, home: SessionRecord, write: &Writer) -> Result<SessionRecord, Refusal> {
        if !crate::homes::is_outdated(&self.state, &home).await {
            return Ok(home);
        }
        self.progress(write, &format!("updating {}", home.address()))
            .await;
        self.still_valid()?;
        crate::homes::update(&self.state, &home)
            .await
            .map_err(|err| Refusal::failed(err.message))
    }

    /// A shell and a command take the same authority, on the WebSockets too:
    /// [`ws::may_enter`]. A session the token may not reach at all (one it
    /// did not create, `Token::reaches_session`) reads as unknown, as on the
    /// ACP transport.
    fn authorize(&self, session: &SessionRecord) -> Result<(), Refusal> {
        if ws::may_enter(&self.token, session) {
            return Ok(());
        }
        let stranger = self.token.session_id.is_none() && !self.token.reaches_session(session);
        if stranger {
            return Err(Refusal::usage(Some(&self.user)));
        }
        Err(Refusal::failed(format!(
            "permission denied: this key cannot enter session {} (needs `acp` on it)",
            session.address()
        )))
    }

    /// A session of the agent the username names, named after it, under the
    /// rules of ACP `session/new`: `session:create`, the token's `agents`
    /// claim, and its bag (a JWT owns the session).
    async fn create(&self, write: &Writer) -> Result<SessionRecord, Refusal> {
        let Some(agent) = (self.options.agents)(self.state.clone(), self.user.clone()).await else {
            return Err(Refusal::usage(Some(&self.user)));
        };
        self.create_as(write, agent, self.user.clone()).await
    }

    /// A session of `agent` named `name`, under the rules of [`Self::create`].
    async fn create_as(
        &self,
        write: &Writer,
        agent: String,
        name: String,
    ) -> Result<SessionRecord, Refusal> {
        let admin = self.token.is_administrative();
        let may_create = admin
            || (self.token.session_id.is_none()
                && self.token.allows(scope::SESSION_CREATE)
                && self.token.allows(scope::ACP));
        if !may_create {
            return Err(Refusal::failed(format!(
                "permission denied: this key cannot start a session of {} (needs `session:create` and `acp`)",
                if self.state.registry.homes().agent(&self.user).is_some() {
                    &agent
                } else {
                    &self.user
                }
            )));
        }
        if !self.token.admits_agent(&agent) {
            return Err(Refusal::failed(format!(
                "permission denied: this token cannot create {agent} sessions"
            )));
        }
        let bag = self
            .state
            .tokens
            .creation_bag(&self.token)
            .map_err(|err| Refusal::failed(err.message))?;
        let mut spec = SessionSpec {
            id: uuid::Uuid::new_v4().to_string(),
            name: Some(name.clone()),
            agent: agent.clone(),
            backend: "nix".to_string(),
            work: None,
            workdir: None,
            guest_workdir: None,
            env: Default::default(),
            workspace: None,
            pull: Default::default(),
            home_seed: None,
            bag,
            creator_token: self.token.creator_token(),
            trigger_key: None,
        };
        let registry = &self.state.registry;
        let handing_over = crate::homes::HANDING_OVER.read().await;
        self.still_valid()?;
        let begun = if registry.homes().agent(&self.user).is_some() {
            registry.begin_home(&mut spec)
        } else {
            registry.begin_create(&mut spec)
        };
        drop(handing_over);
        match begun {
            Ok(record) => {
                self.progress(write, &format!("starting {agent} as {name}"))
                    .await;
                let registry = self.state.registry.clone();
                tokio::spawn(async move { registry.run_create(spec).await });
                Ok(record)
            }
            // Another connection created it first.
            Err(err) => match reached(&self.state, &self.user, &self.token) {
                Ok(Some(session)) => {
                    self.authorize(&session)?;
                    Ok(session)
                }
                _ => Err(Refusal::failed(err.message)),
            },
        }
    }

    /// Wait out a create, start a recycled session over under its id (as ACP
    /// `session/load` does), and resume a stopped, suspended or archived one
    /// (as `rig run` and `rig shell .` do).
    async fn ready(
        &self,
        session: SessionRecord,
        write: &Writer,
    ) -> Result<SessionRecord, Refusal> {
        let mut session = session;
        if session.status == SessionStatus::Recycled {
            self.progress(
                write,
                &format!("{} was recycled; starting it over", session.address()),
            )
            .await;
            let (record, spec) = self
                .state
                .registry
                .renew_recycled(&session.id)
                .await
                .map_err(|err| {
                    Refusal::failed(format!(
                        "cannot restart {}: {}",
                        session.address(),
                        err.message
                    ))
                })?;
            let registry = self.state.registry.clone();
            tokio::spawn(async move { registry.run_create(spec).await });
            session = record;
        }
        if session.status == SessionStatus::Creating {
            self.progress(
                write,
                &format!("waiting for {} to start", session.address()),
            )
            .await;
            session = self
                .state
                .registry
                .when_settled(&session.id, SETTLE_TIMEOUT_MS)
                .await;
        }
        self.still_valid()?;
        match session.status {
            SessionStatus::Running | SessionStatus::Idle => Ok(session),
            SessionStatus::Suspended | SessionStatus::Stopped | SessionStatus::Archived => {
                self.progress(write, &format!("resuming {}", session.address()))
                    .await;
                let resumed = self
                    .state
                    .registry
                    .resume(&session.id)
                    .await
                    .map_err(|err| {
                        Refusal::failed(format!(
                            "cannot resume {}: {}",
                            session.address(),
                            err.message
                        ))
                    })?;
                match resumed.status {
                    SessionStatus::Running | SessionStatus::Idle => Ok(resumed),
                    status => Err(unusable(&resumed, status)),
                }
            }
            status => Err(unusable(&session, status)),
        }
    }

    async fn execute(
        &self,
        session: &SessionRecord,
        write: &Writer,
        input: &mut mpsc::UnboundedReceiver<Input>,
    ) -> u32 {
        let shell = self.options.shell.clone();
        let mut env = ws::shell_env(session, &shell);
        if let Some(terminal) = &self.terminal {
            if !terminal.term.is_empty() {
                env.push(("TERM".to_string(), terminal.term.clone()));
            }
        }
        env.extend(self.env.iter().cloned());
        env.extend(crate::homes::runtime_env(&self.state, session));
        let command = match (&self.mode, &self.terminal) {
            (Mode::Exec(line), _) => vec![shell, "-c".into(), line.clone()],
            (Mode::Shell, Some(_)) => {
                vec![shell, "--noprofile".into(), "--norc".into(), "-i".into()]
            }
            (Mode::Shell, None) => {
                vec![shell, "--noprofile".into(), "--norc".into(), "-s".into()]
            }
        };
        let binds = crate::homes::entry_binds(&self.state, session);
        let (argv, guest_workdir) =
            match ws::enter_session(session, command, env, self.terminal.is_some(), binds) {
                Ok(entered) => entered,
                Err(err) => {
                    self.stderr(write, &Refusal::failed(err.message).message)
                        .await;
                    return 1;
                }
            };
        let ran = match &self.terminal {
            Some(terminal) => run_pty(&argv, &guest_workdir, terminal, write, input).await,
            None => run_piped(&argv, write, input).await,
        };
        match ran {
            Ok(code) => code,
            Err(message) => {
                self.stderr(write, &Refusal::failed(message).message).await;
                1
            }
        }
    }
}

fn unusable(session: &SessionRecord, status: SessionStatus) -> Refusal {
    Refusal::failed(format!(
        "session {} is {}{} — start a new one with `rig run <agent> --new`",
        session.address(),
        status.as_str(),
        session
            .error
            .as_deref()
            .map(|error| format!(": {error}"))
            .unwrap_or_default()
    ))
}

/// Run `argv` with pipes: stdout and stderr to the channel, the channel's data
/// to stdin until its EOF. Answers the exit code (`128 + n` for a signal).
async fn run_piped(
    argv: &[String],
    write: &Writer,
    input: &mut mpsc::UnboundedReceiver<Input>,
) -> Result<u32, String> {
    let mut child = ws::spawn_piped(argv).map_err(|err| err.message)?;
    // stdin is written by its own task: a command that writes more than a
    // pipe holds before it reads its input must not stall its output.
    let (stdin_tx, stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let mut stdin_tx = Some(stdin_tx);
    if let Some(stdin) = child.stdin.take() {
        tokio::spawn(feed(stdin, stdin_rx));
    }
    let (tx, mut output) = mpsc::channel::<(u32, Vec<u8>)>(64);
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(pump(stdout, 0, tx.clone()));
    }
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(pump(stderr, 1, tx.clone()));
    }
    drop(tx);
    let mut output_open = true;
    let code = loop {
        tokio::select! {
            chunk = output.recv(), if output_open => match chunk {
                Some((stream, data)) => {
                    if !write.send(stream, &data).await {
                        let _ = child.kill().await;
                        return Ok(255);
                    }
                }
                None => output_open = false,
            },
            item = input.recv() => match item {
                Some(Input::Data(data)) => {
                    if let Some(stdin) = &stdin_tx {
                        let _ = stdin.send(data);
                    }
                }
                // The writer closes the pipe once it has written the rest:
                // the command's EOF.
                Some(Input::Eof) => stdin_tx = None,
                Some(Input::Resize(..)) => {}
                // The client closed the channel or went away.
                None => {
                    let _ = child.kill().await;
                    return Ok(255);
                }
            },
            status = child.wait() => break match status {
                Ok(status) => exit_code(status),
                Err(_) => 255,
            },
        }
    };
    // What the command wrote before it exited is still in the pipes.
    while output_open {
        match tokio::time::timeout(OUTPUT_GRACE, output.recv()).await {
            Ok(Some((stream, data))) => output_open = write.send(stream, &data).await,
            Ok(None) | Err(_) => output_open = false,
        }
    }
    Ok(code)
}

fn exit_code(status: std::process::ExitStatus) -> u32 {
    use std::os::unix::process::ExitStatusExt;
    match status.code() {
        Some(code) => code as u32,
        None => 128 + status.signal().unwrap_or(0) as u32,
    }
}

/// Write what arrives on `rx` to a child's stdin; closing `rx` closes it.
async fn feed(mut stdin: tokio::process::ChildStdin, mut rx: mpsc::UnboundedReceiver<Vec<u8>>) {
    use tokio::io::AsyncWriteExt;
    while let Some(data) = rx.recv().await {
        if stdin.write_all(&data).await.is_err() {
            return;
        }
    }
}

/// Read a child pipe into `tx`, tagged with its SSH stream (0 data, 1 stderr).
async fn pump<R>(mut reader: R, stream: u32, tx: mpsc::Sender<(u32, Vec<u8>)>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut buf = vec![0u8; 32 * 1024];
    while let Ok(read) = reader.read(&mut buf).await {
        if read == 0 || tx.send((stream, buf[..read].to_vec())).await.is_err() {
            return;
        }
    }
}

/// Run `argv` under a PTY sized as the client asked, resized on
/// `window-change`, until its terminal closes.
async fn run_pty(
    argv: &[String],
    guest_workdir: &str,
    terminal: &Terminal,
    write: &Writer,
    input: &mut mpsc::UnboundedReceiver<Input>,
) -> Result<u32, String> {
    let mut pty = PtyProcess::spawn(argv, guest_workdir, terminal.cols, terminal.rows)
        .map_err(|err| format!("no terminal: {err}"))?;
    loop {
        tokio::select! {
            bytes = pty.output.recv() => match bytes {
                Some(bytes) => {
                    if !write.send(0, &bytes).await {
                        pty.kill();
                        return Ok(255);
                    }
                }
                None => break,
            },
            item = input.recv() => match item {
                Some(Input::Data(data)) => pty.write(&data),
                Some(Input::Resize(cols, rows)) => pty.resize(cols, rows),
                // A terminal has no half-close; the shell ends on its own.
                Some(Input::Eof) => {}
                None => {
                    pty.kill();
                    return Ok(255);
                }
            },
        }
    }
    Ok(pty.wait().await)
}

/// Every request on this channel presents `secret`, whatever the client sent.
fn with_bearer(app: Router, secret: &str) -> Router {
    let bearer: HeaderValue = format!("Bearer {secret}")
        .parse()
        .expect("a minted token is a valid header value");
    app.layer(middleware::from_fn(
        move |mut request: axum::extract::Request, next: Next| {
            let bearer = bearer.clone();
            async move {
                request.headers_mut().insert(header::AUTHORIZATION, bearer);
                // A cookie must not widen what the key may do.
                request.headers_mut().remove(header::COOKIE);
                next.run(request).await
            }
        },
    ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::spec_named;
    use rig_runtime_core::session_fs::SessionFs;
    use rig_runtime_core::tokens::TokenSpec;
    use russh::client;
    use russh::keys::PrivateKeyWithHashAlg;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct Client;

    impl client::Handler for Client {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            _key: &russh::keys::PublicKey,
        ) -> Result<bool, Self::Error> {
            Ok(true)
        }
    }

    /// `relative` inside the first store path whose name contains `marker`.
    fn store_path(marker: &str, relative: &str) -> Option<String> {
        let mut entries: Vec<_> = std::fs::read_dir("/nix/store")
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        entries.sort();
        entries.into_iter().find_map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            if !name.contains(marker) || name.ends_with(".drv") {
                return None;
            }
            let candidate = path.join(relative);
            candidate
                .exists()
                .then(|| candidate.to_string_lossy().into_owned())
        })
    }

    /// The host's bash and coreutils, which a fake session root links into
    /// `/bin`; `None` (and the test skips) on a host without them or without
    /// a working bwrap.
    fn tools() -> Option<(String, String)> {
        let bash = store_path("-bash-", "bin/bash")?;
        let coreutils = store_path("-coreutils-", "bin/stty")?;
        let coreutils = std::path::Path::new(&coreutils)
            .parent()?
            .to_string_lossy()
            .into_owned();
        let bwrap = rig_runtime_core::bwrap::resolve_bwrap().ok()?;
        let works = std::process::Command::new(bwrap)
            .args(["--ro-bind", "/", "/", &bash, "-c", "true"])
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false);
        works.then_some((bash, coreutils))
    }

    /// A session root with `/bin` linked to the host's bash and coreutils.
    fn fake_root(dir: &std::path::Path, (bash, coreutils): &(String, String)) -> String {
        let root = dir.join("root");
        for path in [
            "home/agent",
            "nix/store",
            "tmp",
            "dev",
            "proc",
            "etc",
            "bin",
            "run",
        ] {
            std::fs::create_dir_all(root.join(path)).unwrap();
        }
        for path in ["etc/resolv.conf", "etc/hosts"] {
            std::fs::write(root.join(path), "").unwrap();
        }
        for entry in std::fs::read_dir(coreutils).unwrap().flatten() {
            std::os::unix::fs::symlink(entry.path(), root.join("bin").join(entry.file_name()))
                .unwrap();
        }
        for name in ["bash", "sh"] {
            std::os::unix::fs::symlink(bash, root.join("bin").join(name)).unwrap();
        }
        root.to_string_lossy().into_owned()
    }

    /// Mark `port` as one the session `name` (seeded under `dir`) listens on.
    fn serve(dir: &std::path::Path, name: &str, port: u32) {
        std::fs::write(dir.join(format!("{name}-home/.serves-{port}")), "").unwrap();
    }

    /// A session of `echo` named `name` in `status`, rooted at `root`.
    fn seed(
        state: &AppState,
        dir: &std::path::Path,
        name: &str,
        root: &str,
        status: SessionStatus,
    ) -> String {
        let mut spec = SessionSpec {
            name: Some(name.to_string()),
            ..spec_named("echo")
        };
        let id = state.registry.begin_home(&mut spec).expect("create").id;
        let home = dir.join(format!("{name}-home"));
        let workdir = dir.join(format!("{name}-workdir"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();
        let store = rig_runtime_core::store::SessionStore::open(dir).expect("store");
        let mut record = store.get(&id).expect("get").expect("record");
        record.status = status;
        record.error = (status == SessionStatus::Failed).then(|| "boom".to_string());
        record.fs = Some(SessionFs {
            home_dir: home.to_string_lossy().into_owned(),
            workdir_host_path: workdir.to_string_lossy().into_owned(),
            guest_workdir: "/home/dev/project".to_string(),
            root_store_path: root.to_string(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        });
        store.upsert(&record).expect("upsert");
        id
    }

    struct Runner {
        dir: crate::test_support::TestDir,
        state: AppState,
        addr: std::net::SocketAddr,
    }

    /// A server whose only catalog agent is `echo`.
    async fn runner() -> Runner {
        let dir = crate::test_support::tempdir().unwrap();
        let state = crate::test_support::test_state(dir.path());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let options = Options {
            shell: "/bin/bash".to_string(),
            agents: Arc::new(|_, name| {
                Box::pin(async move { (name == "echo").then(|| "echo-agent".to_string()) })
            }),
            // No test process is a sandboxed session: a session "listens" on
            // the ports `serve` marks in its home.
            serves: Arc::new(|home, _, port| {
                std::path::Path::new(home)
                    .join(format!(".serves-{port}"))
                    .exists()
            }),
        };
        tokio::spawn(serve_on(
            listener,
            state.clone(),
            crate::router(state.clone()),
            options,
        ));
        Runner { dir, state, addr }
    }

    impl Runner {
        /// A client key bound to the token `secret` names.
        fn key(&self, label: &str, secret: &str) -> russh::keys::PrivateKey {
            let identity =
                rig_core::runner::RunnerIdentity::load_or_create(&self.dir.path().join(label))
                    .unwrap();
            let pem = identity
                .private_key()
                .to_openssh(ssh_key::LineEnding::LF)
                .unwrap();
            let key = russh::keys::PrivateKey::from_openssh(pem.as_bytes()).unwrap();
            let line = key.public_key().to_openssh().unwrap();
            assert!(self
                .state
                .tokens
                .bind_ssh_key(secret, &line, label)
                .unwrap());
            key
        }

        fn admin_key(&self) -> russh::keys::PrivateKey {
            self.key("admin", "global-token")
        }

        /// A key for a durable token of `scopes`, bound to no session, that
        /// created the sessions `created` (`Token::reaches_session`).
        fn creator_key(
            &self,
            label: &str,
            scopes: &[&str],
            created: &[&str],
        ) -> russh::keys::PrivateKey {
            let minted = self
                .state
                .tokens
                .mint_durable(
                    TokenSpec {
                        session_id: None,
                        scopes: scopes.iter().map(|s| s.to_string()).collect(),
                        ttl_ms: 0,
                        one_time: false,
                    },
                    label,
                )
                .unwrap();
            let store = rig_runtime_core::store::SessionStore::open(self.dir.path()).unwrap();
            for id in created {
                let mut record = store.get(id).unwrap().unwrap();
                record.creator_token = minted.record.opaque_id.clone();
                store.upsert(&record).unwrap();
            }
            self.key(label, &minted.token)
        }

        /// A key for a durable token of `scopes`, bound to `session` if any.
        fn scoped_key(
            &self,
            label: &str,
            scopes: &[&str],
            session: Option<&str>,
        ) -> russh::keys::PrivateKey {
            let minted = self
                .state
                .tokens
                .mint_durable(
                    TokenSpec {
                        session_id: session.map(str::to_string),
                        scopes: scopes.iter().map(|s| s.to_string()).collect(),
                        ttl_ms: 0,
                        one_time: false,
                    },
                    label,
                )
                .unwrap();
            self.key(label, &minted.token)
        }

        async fn connect(
            &self,
            user: &str,
            key: &russh::keys::PrivateKey,
        ) -> client::Handle<Client> {
            let config = Arc::new(client::Config::default());
            let mut handle = client::connect(config, self.addr, Client).await.unwrap();
            let auth = handle
                .authenticate_publickey(
                    user,
                    PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None),
                )
                .await
                .unwrap();
            assert!(auth.success());
            handle
        }
    }

    #[derive(Debug, Default)]
    struct Outcome {
        code: Option<u32>,
        stdout: String,
        stderr: String,
    }

    /// Read a channel to its close.
    async fn collect(channel: &mut Channel<client::Msg>) -> Outcome {
        let mut outcome = Outcome::default();
        let read = async {
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Data { data } => {
                        outcome.stdout.push_str(&String::from_utf8_lossy(&data))
                    }
                    ChannelMsg::ExtendedData { data, ext: 1 } => {
                        outcome.stderr.push_str(&String::from_utf8_lossy(&data))
                    }
                    ChannelMsg::ExitStatus { exit_status } => outcome.code = Some(exit_status),
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(120), read)
            .await
            .expect("the channel closes");
        outcome
    }

    async fn exec(handle: &client::Handle<Client>, command: &str, stdin: &[u8]) -> Outcome {
        let mut channel = handle.channel_open_session().await.unwrap();
        channel.exec(true, command).await.unwrap();
        channel.data(stdin).await.unwrap();
        channel.eof().await.unwrap();
        collect(&mut channel).await
    }

    /// Read terminal output until it contains `needle`.
    async fn read_until(channel: &mut Channel<client::Msg>, seen: &mut String, needle: &str) {
        let read = async {
            while !seen.contains(needle) {
                match channel.wait().await {
                    Some(ChannelMsg::Data { data }) => {
                        seen.push_str(&String::from_utf8_lossy(&data))
                    }
                    Some(_) => {}
                    None => panic!("the channel closed before {needle:?}; saw {seen:?}"),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), read)
            .await
            .unwrap_or_else(|_| panic!("no {needle:?} in {seen:?}"));
    }

    #[test]
    fn only_loopback_addresses_are_forwarded() {
        for host in [
            "127.0.0.1",
            "127.1.2.3",
            "::1",
            "[::1]",
            "localhost",
            "::ffff:127.0.0.1",
        ] {
            assert!(loopback(host).is_some(), "{host}");
        }
        for host in [
            "10.0.0.1",
            "0.0.0.0",
            "::",
            "example.com",
            "169.254.169.254",
            "",
        ] {
            assert!(loopback(host).is_none(), "{host}");
        }
    }

    #[tokio::test]
    async fn exec_runs_in_the_session_with_stdin_and_its_exit_status() {
        let Some(tools) = tools() else { return };
        assert!(
            crate::use_built_sandbox_helper(),
            "no rig-runtime binary beside the tests: run `cargo test -p rig-runtime`"
        );
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "box",
            &root,
            SessionStatus::Idle,
        );
        let key = runner.admin_key();

        let handle = runner.connect("box", &key).await;
        let outcome = exec(&handle, "pwd; cat; echo oops >&2; exit 7", b"piped\n").await;
        assert_eq!(outcome.code, Some(7), "{outcome:?}");
        assert_eq!(outcome.stdout, "/home/dev/project\npiped\n");
        assert_eq!(outcome.stderr, "oops\n");

        // The id addresses the same session.
        let handle = runner.connect(&id, &key).await;
        let outcome = exec(&handle, "echo $RIG_SESSION_NAME", b"").await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
        assert_eq!(outcome.stdout, "box\n");

        // Output larger than the pipes and the channel window all arrives.
        let outcome = exec(&handle, "head -c 300000 /dev/zero | tr '\\0' a", b"").await;
        assert_eq!(outcome.code, Some(0), "{:?}", outcome.stderr);
        assert_eq!(outcome.stdout.len(), 300000);

        // A background process outlives its exec, as T3's `nohup … serve`
        // must, and does not hold the channel open.
        let outcome = exec(
            &handle,
            "nohup sleep 30 >/dev/null 2>&1 </dev/null & echo $!",
            b"",
        )
        .await;
        assert_eq!(outcome.code, Some(0), "{:?}", outcome.stderr);
        let pid = outcome.stdout.trim().to_string();
        // Every exec of the session shares one PID namespace, which holds
        // nothing but the session: no runtime, no other session.
        let outcome = exec(
            &handle,
            "n=0; for p in /proc/[0-9]*; do n=$((n+1)); done; echo $n; tr '\\0' ' ' < /proc/1/cmdline",
            b"",
        )
        .await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
        let mut lines = outcome.stdout.lines();
        let count: usize = lines.next().unwrap_or("0").parse().unwrap_or(0);
        assert!(count <= 8, "{}", outcome.stdout);
        assert!(
            lines.next().unwrap_or("").contains("bwrap"),
            "{}",
            outcome.stdout
        );
        let other = seed(
            &runner.state,
            runner.dir.path(),
            "other",
            &root,
            SessionStatus::Idle,
        );
        let elsewhere = runner.connect(&other, &key).await;
        let outcome = exec(&elsewhere, &format!("kill -0 {pid}"), b"").await;
        assert_ne!(
            outcome.code,
            Some(0),
            "another session sees {pid}: {outcome:?}"
        );
        let outcome = exec(&handle, &format!("kill -0 {pid} && kill {pid}"), b"").await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");

        // T3's launcher: a login shell reading its script from stdin.
        let wrapper = r#"sh -c 'case "${SHELL##*/}" in bash|zsh|ksh|fish|nu) exec "$SHELL" -l -c "exec sh -s -- key" ;; *) exec sh -l -s -- key ;; esac'"#;
        let outcome = exec(
            &handle,
            wrapper,
            b"set -eu\nprintf '{\"arg\":\"%s\"}\\n' \"$1\"\n",
        )
        .await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
        assert_eq!(outcome.stdout, "{\"arg\":\"key\"}\n");
    }

    #[tokio::test]
    async fn a_stopped_session_is_resumed_first() {
        let Some(tools) = tools() else { return };
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        for (name, status) in [
            ("stopped", SessionStatus::Stopped),
            ("archived", SessionStatus::Archived),
        ] {
            seed(&runner.state, runner.dir.path(), name, &root, status);
            let handle = runner.connect(name, &runner.admin_key()).await;
            let outcome = exec(&handle, "echo up", b"").await;
            assert!(
                outcome.stderr.starts_with(&format!("resuming {name}\n")),
                "{outcome:?}"
            );
            assert_eq!(outcome.code, Some(0), "{outcome:?}");
            assert_eq!(outcome.stdout, "up\n");
            let session = runner.state.registry.resolve(name).unwrap().unwrap();
            assert!(session.status.is_live(), "{:?}", session.status);
        }
    }

    /// A free loopback port, released for the caller to bind.
    async fn free_port() -> u16 {
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    }

    /// Connect to `port` until something answers, then send `hello` and read
    /// the echo.
    async fn echo_through(port: u16) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                stream.write_all(b"hello").await.unwrap();
                let mut answer = String::new();
                let read = tokio::time::timeout(
                    Duration::from_secs(5),
                    stream.read_to_string(&mut answer),
                )
                .await;
                if matches!(read, Ok(Ok(_))) && !answer.is_empty() {
                    return answer;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "nothing forwarded on {port}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// A loopback server that answers `echo:` and the first five bytes.
    async fn echo_server() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut line = vec![0u8; 5];
                    if socket.read_exact(&mut line).await.is_ok() {
                        let _ = socket.write_all(b"echo:").await;
                        let _ = socket.write_all(&line).await;
                    }
                });
            }
        });
        port
    }

    /// The OpenSSH client the way T3's desktop launcher drives it: a login
    /// shell reading the launch script from stdin, then `-L` forwards both
    /// directly and through a ControlMaster.
    #[tokio::test]
    async fn openssh_drives_the_t3_launcher_shape() {
        let Some(tools) = tools() else { return };
        let has_ssh = std::process::Command::new("ssh")
            .arg("-V")
            .output()
            .is_ok_and(|out| out.status.success());
        if !has_ssh {
            return;
        }
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        seed(
            &runner.state,
            runner.dir.path(),
            "box",
            &root,
            SessionStatus::Idle,
        );
        runner.admin_key();
        let identity = runner.dir.path().join("admin").join("identity");
        let control = runner.dir.path().join("cm");
        let base = |extra: &[&str]| -> tokio::process::Command {
            let mut command = tokio::process::Command::new("ssh");
            command
                .args(["-F", "none", "-i"])
                .arg(&identity)
                .args([
                    "-o",
                    "IdentitiesOnly=yes",
                    "-o",
                    "StrictHostKeyChecking=no",
                    "-o",
                    "UserKnownHostsFile=/dev/null",
                    "-o",
                    "GlobalKnownHostsFile=/dev/null",
                    "-o",
                    "LogLevel=ERROR",
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "RemoteCommand=none",
                    "-o",
                    "RequestTTY=no",
                    "-p",
                ])
                .arg(runner.addr.port().to_string())
                .args(extra)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            command
        };

        // The launch: `sh -c '<wrapper>'` with the script on stdin, its last
        // stdout line the answer.
        let wrapper = r#"sh -c 'case "${SHELL##*/}" in bash|zsh|ksh|fish|nu) exec "$SHELL" -l -c "exec sh -s -- key" ;; *) exec sh -l -s -- key ;; esac'"#;
        let mut launch = base(&["--", "box@127.0.0.1", wrapper]).spawn().unwrap();
        let mut stdin = launch.stdin.take().unwrap();
        stdin
            .write_all(b"set -eu\nmkdir -p \"$HOME/.t3\"\nprintf '{\"remotePort\":1,\"key\":\"%s\"}\\n' \"$1\"\n")
            .await
            .unwrap();
        drop(stdin);
        let out = tokio::time::timeout(Duration::from_secs(30), launch.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "{\"remotePort\":1,\"key\":\"key\"}\n"
        );

        // A direct tunnel: `-n -N -L`.
        let remote = echo_server().await;
        let local = free_port().await;
        let forward = format!("{local}:127.0.0.1:{remote}");
        let _direct = base(&[
            "-o",
            "ExitOnForwardFailure=yes",
            "-n",
            "-N",
            "-L",
            &forward,
            "--",
            "box@127.0.0.1",
        ])
        .spawn()
        .unwrap();
        assert_eq!(echo_through(local).await, "echo:hello");

        // Through a ControlMaster: `-O check`, then a mux client holding a
        // `cat` session open beside its forward.
        let control_path = format!("ControlPath={}", control.display());
        let master = base(&[
            "-o",
            &control_path,
            "-o",
            "ControlMaster=yes",
            "-o",
            "ControlPersist=no",
            "-N",
            "--",
            "box@127.0.0.1",
        ])
        .spawn()
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let check = base(&["-o", &control_path, "-O", "check", "--", "box@127.0.0.1"])
                .output()
                .await
                .unwrap();
            if check.status.success() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no master: {check:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let local = free_port().await;
        let forward = format!("127.0.0.1:{local}:127.0.0.1:{remote}");
        let mut mux = base(&[
            "-o",
            &control_path,
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ControlMaster=no",
            "-T",
            "-L",
            &forward,
            "--",
            "box@127.0.0.1",
            "sh -c 'exec cat >/dev/null'",
        ])
        .spawn()
        .unwrap();
        assert_eq!(echo_through(local).await, "echo:hello");
        // Closing the held stdin ends the `cat` session and the mux client.
        drop(mux.stdin.take());
        let status = tokio::time::timeout(Duration::from_secs(15), mux.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success(), "{status:?}");
        drop(master);
    }

    #[tokio::test]
    async fn a_pty_shell_is_interactive_and_follows_window_changes() {
        let Some(tools) = tools() else { return };
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        seed(
            &runner.state,
            runner.dir.path(),
            "box",
            &root,
            SessionStatus::Running,
        );
        // `acp` on the session is enough for a shell, as on `/shell/ws`.
        let id = runner.state.registry.resolve("box").unwrap().unwrap().id;
        let acp = runner.scoped_key("acp", &[scope::ACP], Some(&id));
        let handle = runner.connect("box", &acp).await;

        let mut channel = handle.channel_open_session().await.unwrap();
        channel
            .request_pty(true, "xterm-256color", 80, 24, 0, 0, &[])
            .await
            .unwrap();
        channel.request_shell(true).await.unwrap();
        let mut seen = String::new();
        channel.data(&b"stty size; echo $TERM\n"[..]).await.unwrap();
        read_until(&mut channel, &mut seen, "24 80").await;
        read_until(&mut channel, &mut seen, "xterm-256color").await;
        channel.window_change(100, 30, 0, 0).await.unwrap();
        channel.data(&b"stty size\n"[..]).await.unwrap();
        read_until(&mut channel, &mut seen, "30 100").await;
        channel.data(&b"exit 5\n"[..]).await.unwrap();
        let outcome = collect(&mut channel).await;
        assert_eq!(outcome.code, Some(5), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_shell_without_a_pty_reads_commands_from_stdin() {
        let Some(tools) = tools() else { return };
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        seed(
            &runner.state,
            runner.dir.path(),
            "box",
            &root,
            SessionStatus::Idle,
        );
        let handle = runner.connect("box", &runner.admin_key()).await;

        let mut channel = handle.channel_open_session().await.unwrap();
        channel.request_shell(true).await.unwrap();
        channel
            .data(&b"echo $((6 * 7))\nexit 3\n"[..])
            .await
            .unwrap();
        channel.eof().await.unwrap();
        let outcome = collect(&mut channel).await;
        assert_eq!(outcome.code, Some(3), "{outcome:?}");
        assert_eq!(outcome.stdout, "42\n");
    }

    #[tokio::test]
    async fn direct_tcpip_reaches_loopback_listeners_only() {
        let runner = runner().await;
        let port = echo_server().await;
        let handle = runner.connect("rig", &runner.admin_key()).await;

        let channel = handle
            .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 40000)
            .await
            .unwrap();
        let mut stream = channel.into_stream();
        stream.write_all(b"hello").await.unwrap();
        let mut answer = String::new();
        tokio::time::timeout(Duration::from_secs(10), stream.read_to_string(&mut answer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(answer, "echo:hello");

        for host in ["10.1.2.3", "example.com", "0.0.0.0"] {
            assert!(
                handle
                    .channel_open_direct_tcpip(host, port as u32, "127.0.0.1", 40000)
                    .await
                    .is_err(),
                "{host}"
            );
        }
        // Nothing listening: the open fails rather than hanging.
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", closed_port as u32, "127.0.0.1", 40000)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_forward_takes_exec_authority_on_the_named_session() {
        let runner = runner().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port() as u32;
        tokio::spawn(async move { while listener.accept().await.is_ok() {} });
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "box",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        serve(runner.dir.path(), "box", port);
        let acp = runner.creator_key("acp", &[scope::ACP], &[&id]);
        let context = runner.scoped_key("context", &[scope::CONTEXT], None);
        // `acp` on a session another token created forwards nothing.
        let stranger = runner.scoped_key("stranger", &[scope::ACP], None);
        let handle = runner.connect("box", &stranger).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());

        let handle = runner.connect("box", &acp).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_ok());
        let handle = runner.connect("rig", &acp).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());
        let handle = runner.connect("box", &context).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_forward_reaches_only_the_ports_the_session_listens_on() {
        let runner = runner().await;
        let port = echo_server().await as u32;
        let mine = seed(
            &runner.state,
            runner.dir.path(),
            "mine",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let theirs = seed(
            &runner.state,
            runner.dir.path(),
            "theirs",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        // Another holder's server on the shared loopback.
        serve(runner.dir.path(), "theirs", port);
        let key = runner.creator_key("holder", &[scope::ACP], &[&mine]);
        let handle = runner.connect("mine", &key).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());
        serve(runner.dir.path(), "mine", port);
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_ok());
        // The administrative token keeps reaching any loopback port.
        let other = echo_server().await as u32;
        let admin = runner.connect(&theirs, &runner.admin_key()).await;
        assert!(admin
            .channel_open_direct_tcpip("127.0.0.1", other, "127.0.0.1", 1)
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn the_username_names_a_session_an_agent_or_the_runner() {
        let runner = runner().await;
        let key = runner.admin_key();

        let handle = runner.connect("rig", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
        assert!(
            outcome.stderr.contains("This is a rig runner"),
            "{outcome:?}"
        );

        let handle = runner.connect("nobody-here", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("no session or agent named 'nobody-here'"),
            "{outcome:?}"
        );
        assert!(runner
            .state
            .registry
            .resolve("nobody-here")
            .unwrap()
            .is_none());

        // An agent the runner knows gets a session named after it. This
        // `echo-agent` cannot build here, so the create fails and says so.
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        let session = runner
            .state
            .registry
            .resolve("echo")
            .unwrap()
            .expect("a session named after the agent");
        assert_eq!(session.agent, "echo-agent");
        assert!(
            outcome.stderr.contains("starting echo-agent as echo"),
            "{outcome:?}"
        );
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome.stderr.contains("session echo is failed"),
            "{outcome:?}"
        );

        // The next login finds that session instead of creating another.
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(!outcome.stderr.contains("starting"), "{outcome:?}");
        let named: Vec<_> = runner
            .state
            .registry
            .list()
            .unwrap()
            .into_iter()
            .filter(|s| s.agent == "echo-agent")
            .collect();
        assert_eq!(named.len(), 1);
    }

    #[tokio::test]
    async fn failed_sessions_are_refused_and_recycled_ones_start_over() {
        let runner = runner().await;
        let key = runner.admin_key();
        seed(
            &runner.state,
            runner.dir.path(),
            "dead",
            "/nix/store/none",
            SessionStatus::Failed,
        );
        let handle = runner.connect("dead", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome.stderr.contains("session dead is failed: boom"),
            "{outcome:?}"
        );

        // A recycled session starts over under its id, as ACP `session/load`
        // does. This one's agent cannot build here, so the restart fails.
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "gone",
            "/nix/store/none",
            SessionStatus::Recycled,
        );
        let handle = runner.connect("gone", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(
            outcome
                .stderr
                .starts_with("gone was recycled; starting it over\n"),
            "{outcome:?}"
        );
        let after = runner.state.registry.get(&id).unwrap().unwrap();
        assert_ne!(after.status, SessionStatus::Recycled);
        assert_eq!(after.name.as_deref(), Some("gone"));
    }

    #[tokio::test]
    async fn scopes_decide_who_runs_what() {
        let runner = runner().await;
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "box",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let other = seed(
            &runner.state,
            runner.dir.path(),
            "other",
            "/nix/store/none",
            SessionStatus::Idle,
        );

        // No `acp`: no command, even in a session the token created.
        let context = runner.creator_key("context", &[scope::CONTEXT], &[&id]);
        let handle = runner.connect("box", &context).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(outcome.stderr.contains("permission denied"), "{outcome:?}");

        // `acp` bound to no session reaches only what it created: a session
        // another token created reads as unknown (a connect link's token).
        let connect = runner.creator_key("connect", &[scope::ACP], &[&id]);
        let handle = runner.connect("other", &connect).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
        assert!(
            outcome.stderr.contains("no session or agent named 'other'"),
            "{outcome:?}"
        );

        // `acp` bound to another session: no command here.
        let bound = runner.scoped_key("bound", &[scope::ACP], Some(&other));
        let handle = runner.connect("box", &bound).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(outcome.stderr.contains("permission denied"), "{outcome:?}");

        // `acp` on the session passes for a shell as for a command (the fake
        // root has no shell, so it fails past the check).
        let acp = runner.scoped_key("acp", &[scope::ACP], Some(&id));
        let handle = runner.connect("box", &acp).await;
        let mut channel = handle.channel_open_session().await.unwrap();
        channel.request_shell(true).await.unwrap();
        let outcome = collect(&mut channel).await;
        assert!(!outcome.stderr.contains("permission denied"), "{outcome:?}");

        // Starting an agent's session takes `session:create` as well.
        let handle = runner
            .connect("echo", &runner.scoped_key("acp-only", &[scope::ACP], None))
            .await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(outcome.stderr.contains("session:create"), "{outcome:?}");
        assert!(runner.state.registry.resolve("echo").unwrap().is_none());
    }

    #[tokio::test]
    async fn the_api_subsystem_ignores_the_username() {
        let runner = runner().await;
        // `ssh -s host rig-api` logs in as the local account.
        let handle = runner.connect("someone-local", &runner.admin_key()).await;
        let channel = handle.channel_open_session().await.unwrap();
        channel
            .request_subsystem(true, API_SUBSYSTEM)
            .await
            .unwrap();
        let mut stream = channel.into_stream();
        stream
            .write_all(b"GET /v1/sessions HTTP/1.1\r\nHost: rig\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        tokio::time::timeout(
            Duration::from_secs(10),
            stream.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("\"sessions\""), "{response}");
        // Its in-memory token dies with the connection.
        let before = runner.state.tokens.len();
        drop(stream);
        drop(handle);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while runner.state.tokens.len() >= before && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(runner.state.tokens.len() < before);
    }

    /// A JWT the administrator minted, and a key bound to it.
    fn jwt_key(
        runner: &Runner,
        label: &str,
        scopes: &[&str],
        agents: Option<&[&str]>,
    ) -> (String, russh::keys::PrivateKey) {
        let request: rig_runtime_core::token_bags::MintRequest =
            serde_json::from_value(serde_json::json!({
                "label": label,
                "scopes": scopes,
                "agents": agents,
            }))
            .unwrap();
        let minted = runner
            .state
            .tokens
            .jwt()
            .expect("the runtime issues JWTs")
            .mint(&Token::administrative(), request)
            .expect("mint");
        let key = runner.key(label, &minted.token);
        (minted.jti, key)
    }

    #[tokio::test]
    async fn a_jwt_key_owns_what_it_starts_and_reaches_nothing_else() {
        let runner = runner().await;
        let (jti, key) = jwt_key(
            &runner,
            "laptop",
            &[scope::ACP, scope::SESSION_CREATE],
            Some(&["echo-agent"]),
        );

        // The agent it may start: a session the JWT owns.
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(
            outcome.stderr.contains("starting echo-agent as echo"),
            "{outcome:?}"
        );
        let started = runner.state.registry.resolve("echo").unwrap().unwrap();
        assert_eq!(started.token_jti.as_deref(), Some(jti.as_str()));

        // A session someone else started reads as unknown.
        seed(
            &runner.state,
            runner.dir.path(),
            "theirs",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let handle = runner.connect("theirs", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("no session or agent named 'theirs'"),
            "{outcome:?}"
        );
        // And forwards follow ownership.
        let port = echo_server().await as u32;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());
        let mine = seed(
            &runner.state,
            runner.dir.path(),
            "mine",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let store = rig_runtime_core::store::SessionStore::open(runner.dir.path()).unwrap();
        let mut record = store.get(&mine).unwrap().unwrap();
        record.token_jti = Some(jti.clone());
        store.upsert(&record).unwrap();
        serve(runner.dir.path(), "mine", port);
        let handle = runner.connect("mine", &key).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_ok());

        // The API over SSH carries the same grant: it lists only its own.
        let channel = handle.channel_open_session().await.unwrap();
        channel
            .request_subsystem(true, API_SUBSYSTEM)
            .await
            .unwrap();
        let mut stream = channel.into_stream();
        stream
            .write_all(b"GET /v1/sessions HTTP/1.1\r\nHost: rig\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        tokio::time::timeout(
            Duration::from_secs(10),
            stream.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("\"mine\""), "{response}");
        assert!(response.contains("\"echo\""), "{response}");
        assert!(!response.contains("\"theirs\""), "{response}");
    }

    #[tokio::test]
    async fn a_jwt_key_starts_only_the_agents_it_names() {
        let runner = runner().await;
        let (_, key) = jwt_key(
            &runner,
            "narrow",
            &[scope::ACP, scope::SESSION_CREATE],
            Some(&["other"]),
        );
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("this token cannot create echo-agent sessions"),
            "{outcome:?}"
        );
        assert!(runner.state.registry.resolve("echo").unwrap().is_none());
    }

    /// A session a JWT's SSH key starts gets the JWT's bag at once: binding
    /// the key kept the bag key, sealed to the runner. A later value reaches
    /// the session when the key comes back.
    #[tokio::test]
    async fn a_jwt_key_brings_the_bag_into_what_it_starts() {
        let runner = runner().await;
        let bags = runner.state.tokens.jwt().expect("the runtime issues JWTs");
        let request: rig_runtime_core::token_bags::MintRequest =
            serde_json::from_value(serde_json::json!({
                "label": "laptop",
                "scopes": [scope::ACP, scope::SESSION_CREATE],
            }))
            .unwrap();
        let minted = bags.mint(&Token::administrative(), request).unwrap();
        bags.set_secret(
            &Token::administrative(),
            &minted.jti,
            "GITLAB_TOKEN",
            "glpat-ssh",
        )
        .unwrap();
        let key = runner.key("laptop", &minted.token);

        let handle = runner.connect("echo", &key).await;
        exec(&handle, "true", b"").await;
        let started = runner.state.registry.resolve("echo").unwrap().unwrap();
        assert_eq!(started.token_jti.as_deref(), Some(minted.jti.as_str()));
        assert_eq!(started.secret_env()["GITLAB_TOKEN"], "glpat-ssh");

        bags.set_secret(
            &Token::administrative(),
            &minted.jti,
            "GITLAB_TOKEN",
            "glpat-rotated",
        )
        .unwrap();
        let handle = runner.connect("echo", &key).await;
        exec(&handle, "true", b"").await;
        let again = runner.state.registry.resolve("echo").unwrap().unwrap();
        assert_eq!(again.secret_env()["GITLAB_TOKEN"], "glpat-rotated");
    }

    /// An opaque key (a connect link's token) records itself on what it
    /// starts, so it reaches that session and no other.
    #[tokio::test]
    async fn an_opaque_key_reaches_what_it_starts() {
        let runner = runner().await;
        let key = runner.creator_key("connect", &[scope::ACP, scope::SESSION_CREATE], &[]);
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(
            outcome.stderr.contains("starting echo-agent as echo"),
            "{outcome:?}"
        );
        let started = runner.state.registry.resolve("echo").unwrap().unwrap();
        assert!(started.creator_token.is_some());
        assert!(started.token_jti.is_none());
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(!outcome.stderr.contains("no session"), "{outcome:?}");
    }

    /// `desk` lands in the key's own home, `desk-<owner>`, created on the first
    /// login as an agent login creates its session; another token gets
    /// another home.
    #[tokio::test]
    async fn a_home_login_lands_in_a_home_per_token() {
        let runner = runner().await;
        let (first, first_key) = jwt_key(
            &runner,
            "laptop",
            &[scope::ACP, scope::SESSION_CREATE],
            None,
        );
        let (second, second_key) = jwt_key(
            &runner,
            "desktop",
            &[scope::ACP, scope::SESSION_CREATE],
            Some(&["desk-env", "claude-code"]),
        );
        for (jti, key) in [(&first, &first_key), (&second, &second_key)] {
            let handle = runner.connect("desk", key).await;
            let outcome = exec(&handle, "true", b"").await;
            let name = homes::home_name("desk", jti);
            assert!(
                outcome
                    .stderr
                    .contains(&format!("starting desk-env as {name}")),
                "{outcome:?}"
            );
            let home = runner.state.registry.resolve(&name).unwrap().unwrap();
            assert_eq!(home.agent, "desk-env");
            assert_eq!(home.token_jti.as_deref(), Some(jti.as_str()));
        }
        assert_ne!(
            homes::home_name("desk", &first),
            homes::home_name("desk", &second)
        );
        // The next login finds the home instead of creating another.
        let handle = runner.connect("desk", &first_key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(!outcome.stderr.contains("starting"), "{outcome:?}");
        // Nobody reaches another's home by its name.
        let handle = runner
            .connect(&homes::home_name("desk", &second), &first_key)
            .await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_home_login_is_refused_without_a_home_to_own() {
        let runner = runner().await;
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "box",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let bound = runner.scoped_key("bound", &[scope::ACP, scope::SESSION_CREATE], Some(&id));
        let handle = runner.connect("desk", &bound).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome.stderr.contains("bound to one session"),
            "{outcome:?}"
        );

        let (_, narrow) = jwt_key(
            &runner,
            "narrow",
            &[scope::ACP, scope::SESSION_CREATE],
            Some(&["claude-code"]),
        );
        let handle = runner.connect("desk", &narrow).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("`agents` claim does not name desk-env"),
            "{outcome:?}"
        );

        let (jti, reader) = jwt_key(&runner, "reader", &[scope::ACP], None);
        let handle = runner.connect("desk", &reader).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(outcome.stderr.contains("session:create"), "{outcome:?}");
        assert!(runner
            .state
            .registry
            .resolve(&homes::home_name("desk", &jti))
            .unwrap()
            .is_none());
    }

    /// A `desk-env` home owned by the JWT `jti`, rooted at `root`.
    fn seed_home(runner: &Runner, jti: &str, root: &str) -> String {
        let name = homes::home_name("desk", jti);
        let id = seed(
            &runner.state,
            runner.dir.path(),
            &name,
            root,
            SessionStatus::Idle,
        );
        let store = rig_runtime_core::store::SessionStore::open(runner.dir.path()).unwrap();
        let mut record = store.get(&id).unwrap().unwrap();
        record.agent = "desk-env".into();
        record.token_jti = Some(jti.to_string());
        let agent_dir = runner.dir.path().join(format!("{name}-agent"));
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("runtime.json"),
            r#"{"home":{"runtimeAccess":true,"workspace":true,"artifacts":{"tool":{
                "archive":"https://x.invalid/{version}.tar.gz",
                "checksums":"https://x.invalid/{version}/SUMS",
                "platforms":{},"executable":"tool"}}}}"#,
        )
        .unwrap();
        record.fs.as_mut().unwrap().materialize_path =
            Some(agent_dir.to_string_lossy().into_owned());
        store.upsert(&record).unwrap();
        id
    }

    /// Every entry into a home gets the home token: a delegate of the owner
    /// that is minted once, reaches the owner's sessions, and never enters
    /// the home itself. What its layers declare as artifacts is there,
    /// read-only, also a version fetched while the entry runs.
    #[tokio::test]
    async fn a_home_entry_gets_the_home_token_and_the_artifacts() {
        let Some(tools) = tools() else { return };
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        let (jti, key) = jwt_key(
            &runner,
            "laptop",
            &[scope::ACP, scope::SESSION_CREATE],
            None,
        );
        let id = seed_home(&runner, &jti, &root);
        let handle = runner.connect("desk", &key).await;
        let outcome = exec(
            &handle,
            "printf '%s\\n' \"$RIG_RUNTIME_URL\" \"$RIG_RUNTIME_TOKEN\"",
            b"",
        )
        .await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
        let lines: Vec<&str> = outcome.stdout.lines().collect();
        assert!(lines[0].starts_with("http://127.0.0.1:"), "{outcome:?}");
        let home_token = lines[1].to_string();
        let token = runner.state.tokens.validate(&home_token).expect("valid");
        assert_eq!(token.delegate_of(), Some(jti.as_str()));
        let home = runner.state.registry.get(&id).unwrap().unwrap();
        assert_eq!(home.home_token_jti, token.jti);
        assert!(!ws::may_enter(&token, &home), "never into its own home");
        assert!(!token.reaches_session(&home));

        let outcome = exec(&handle, "printf %s \"$RIG_RUNTIME_TOKEN\"", b"").await;
        assert_eq!(outcome.stdout, home_token, "minted once");

        let declared = runner.state.registry.homes().declaration(&home).unwrap();
        let cached = rig_runtime_core::homes::artifacts::ArtifactCache::of(runner.dir.path())
            .source_dir("tool", &declared.artifacts["tool"]);
        let late = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            std::fs::create_dir_all(cached.join("1.0.0")).unwrap();
            std::fs::write(cached.join("1.0.0/tool"), "here").unwrap();
        });
        let outcome = exec(
            &handle,
            "f=/run/rig/artifacts/tool/1.0.0/tool; for i in 1 2 3 4 5 6 7 8 9 10; do \
             [ -e $f ] && break; sleep 0.3; done; cat $f; echo x > $f",
            b"",
        )
        .await;
        late.await.unwrap();
        assert_eq!(outcome.stdout, "here", "{outcome:?}");
        assert_ne!(outcome.code, Some(0), "the cache is read-only: {outcome:?}");

        // Only the home's own token asks for a version, and only of what its
        // layers declare.
        let path = "/v1/homes/artifacts/tool";
        let body = r#"{"version":"../1.0.0"}"#;
        let ask = |path: &str, token: &str| {
            crate::test_support::call_raw(
                runner.state.clone(),
                crate::test_support::post(path, Some(token), body),
            )
        };
        let (status, text) = ask(path, &home_token).await;
        assert_eq!(status, axum::http::StatusCode::BAD_GATEWAY, "{text}");
        assert!(text.contains("not a release version"), "{text}");
        let (status, _) = ask("/v1/homes/artifacts/other", &home_token).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
        let (status, _) = ask(path, "global-token").await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);

        // A home whose image lost the declaration gets nothing.
        let agent_dir = home.fs.as_ref().unwrap().materialize_path.clone().unwrap();
        std::fs::write(format!("{agent_dir}/runtime.json"), "{}").unwrap();
        assert!(crate::homes::runtime_env(&runner.state, &home).is_empty());
        assert!(crate::homes::entry_binds(&runner.state, &home)
            .read_only
            .is_empty());

        // A token its home holds stays.
        crate::homes::revoke_unheld_tokens(&runner.state);
        assert!(runner.state.tokens.validate(&home_token).is_some());
        // Deleting the home revokes its token.
        crate::homes::revoke_home_token(&runner.state, &home);
        assert!(runner.state.tokens.validate(&home_token).is_none());
    }

    /// A forward as `desk` goes to the caller's home and only to what that
    /// home serves: another holder's `desk` login does not reach it.
    #[tokio::test]
    async fn a_home_forward_reaches_only_the_callers_home() {
        let runner = runner().await;
        let (jti, key) = jwt_key(&runner, "one", &[scope::ACP, scope::SESSION_CREATE], None);
        let (other_jti, other_key) =
            jwt_key(&runner, "two", &[scope::ACP, scope::SESSION_CREATE], None);
        seed_home(&runner, &jti, "/nix/store/none");
        seed_home(&runner, &other_jti, "/nix/store/none");
        let port = echo_server().await;
        let home = runner
            .dir
            .path()
            .join(format!("{}-home", homes::home_name("desk", &jti)));
        std::fs::write(home.join(format!(".serves-{port}")), "").unwrap();

        let handle = runner.connect("desk", &key).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 1)
            .await
            .is_ok());
        let handle = runner.connect("desk", &other_key).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 1)
            .await
            .is_err());
    }

    /// Anyone can compute the administrator's home name. A session that has it
    /// and is not the administrator's home is not logged in to.
    #[tokio::test]
    async fn a_home_login_does_not_enter_another_session_of_that_name() {
        let runner = runner().await;
        let name = homes::home_name("desk", rig_runtime_core::tokens::ADMIN_OWNER);
        let mut spec = SessionSpec {
            name: Some(name.clone()),
            ..spec_named("desk-env")
        };
        let err = runner.state.registry.begin_create(&mut spec).unwrap_err();
        assert!(err.message.contains("reserved"), "{}", err.message);
        // Nor by way of the agent's name.
        let agent = format!("repo.example/x/{name}:latest");
        let mut spec = spec_named(&agent);
        let created = runner.state.registry.begin_create(&mut spec).unwrap();
        assert_eq!(created.name, Some(format!("{name}-alpha")));
        let registry = &runner.state.registry;
        registry.begin_unbound("u1", "nix", None, None).unwrap();
        let bound = registry.bind_agent("u1", &agent, None).await.unwrap();
        assert_eq!(bound.name, Some(format!("{name}-bravo")));

        // One from before names were reserved.
        let (jti, _) = jwt_key(&runner, "one", &[scope::ACP, scope::SESSION_CREATE], None);
        let id = seed(
            &runner.state,
            runner.dir.path(),
            &name,
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let store = rig_runtime_core::store::SessionStore::open(runner.dir.path()).unwrap();
        let mut record = store.get(&id).unwrap().unwrap();
        let port = echo_server().await;
        serve(runner.dir.path(), &name, port as u32);
        let admin = runner.admin_key();
        for (agent, owner) in [("echo", None), ("desk-env", Some(jti))] {
            record.agent = agent.into();
            record.token_jti = owner;
            store.upsert(&record).unwrap();
            let handle = runner.connect("desk", &admin).await;
            let outcome = exec(&handle, "true", b"").await;
            assert_eq!(outcome.code, Some(1), "{outcome:?}");
            assert!(outcome.stderr.contains("is not a desk home"), "{outcome:?}");
            assert!(handle
                .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 1)
                .await
                .is_err());
        }
        // The administrator's own home is one that no token owns.
        record.agent = "desk-env".into();
        record.token_jti = None;
        store.upsert(&record).unwrap();
        let handle = runner.connect("desk", &admin).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 1)
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn revoking_a_token_ends_its_connections() {
        let runner = runner().await;
        let (gone, gone_key) = jwt_key(&runner, "one", &[scope::ACP], None);
        let (_, kept_key) = jwt_key(&runner, "two", &[scope::ACP], None);
        let gone_connection = runner.connect("echo", &gone_key).await;
        let kept_connection = runner.connect("echo", &kept_key).await;
        // What `DELETE /v1/tokens/<id>` does.
        let admin = Token::administrative();
        let bags = runner.state.tokens.jwt().unwrap();
        bags.revoke(&admin, &gone).unwrap();
        // Before the connection noticed: no new channel gets anything.
        if let Ok(channel) = gone_connection.channel_open_session().await {
            let _ = channel.exec(true, "true").await;
            let mut channel = channel;
            let outcome = collect(&mut channel).await;
            assert_eq!(outcome.code, None, "{outcome:?}");
        }
        recheck_logins();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !gone_connection.is_closed() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the connection ends");
        assert!(!kept_connection.is_closed());
    }

    /// A client can keep its end open after the disconnect, or keep the server
    /// from sending it: the server reads its own queue only once a key
    /// exchange that has begun is over.
    #[tokio::test]
    async fn a_client_that_does_not_leave_loses_its_connection() {
        for stalls in [false, true] {
            let runner = runner().await;
            let (gone, key) = jwt_key(&runner, "one", &[scope::ACP], None);
            let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = relay.local_addr().unwrap();
            let server = runner.addr;
            let (silence, silent) = tokio::sync::oneshot::channel();
            let ended = tokio::spawn(async move {
                let (client, _) = relay.accept().await.unwrap();
                let server = tokio::net::TcpStream::connect(server).await.unwrap();
                let (mut client_in, mut client_out) = client.into_split();
                let (mut server_in, mut server_out) = server.into_split();
                let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
                let up = tokio::spawn(async move {
                    tokio::select! {
                        _ = tokio::io::copy(&mut client_in, &mut server_out) => {}
                        _ = stopped => {}
                    }
                    server_out
                });
                // From here on the client hears nothing.
                tokio::select! {
                    _ = tokio::io::copy(&mut server_in, &mut client_out) => panic!("closed"),
                    _ = silent => {}
                }
                let _ = server_in.read_to_end(&mut Vec::new()).await;
                if !stalls {
                    // It said all it had to say, which is not yet the end: it
                    // is when the server answers what arrives with a reset.
                    stop.send(()).unwrap();
                    let mut server_out = up.await.unwrap();
                    tokio::time::sleep(LEAVE * 2).await;
                    let _ = server_out.write_all(b"x").await;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    assert!(server_out.write_all(b"x").await.is_err());
                }
            });
            let mut config = client::Config::default();
            if stalls {
                config.limits.rekey_time_limit = Duration::from_millis(500);
            }
            let mut handle = client::connect(Arc::new(config), addr, Client)
                .await
                .unwrap();
            let key = PrivateKeyWithHashAlg::new(Arc::new(key), None);
            let auth = handle.authenticate_publickey("echo", key).await.unwrap();
            assert!(auth.success());
            silence.send(()).unwrap();
            if stalls {
                // Its next packet begins an exchange that never goes on.
                tokio::time::sleep(Duration::from_secs(1)).await;
                let open = handle.channel_open_session();
                let _ = tokio::time::timeout(Duration::from_millis(500), open).await;
            }
            let bags = runner.state.tokens.jwt().unwrap();
            bags.revoke(&Token::administrative(), &gone).unwrap();
            let told = std::time::Instant::now();
            recheck_logins();
            tokio::time::timeout(Duration::from_secs(20), ended)
                .await
                .unwrap_or_else(|_| panic!("the connection stays (stalls: {stalls})"))
                .unwrap();
            assert!(told.elapsed() >= LEAVE, "stalls: {stalls}");
        }
    }

    /// A session at `root` that a new token owns, the token and its key.
    fn owned(runner: &Runner, root: &str) -> (String, russh::keys::PrivateKey) {
        let (jti, key) = jwt_key(runner, "one", &[scope::ACP], None);
        let (state, dir) = (&runner.state, runner.dir.path());
        let id = seed(state, dir, "mine", root, SessionStatus::Idle);
        let store = rig_runtime_core::store::SessionStore::open(dir).unwrap();
        let mut record = store.get(&id).unwrap().unwrap();
        record.token_jti = Some(jti.clone());
        store.upsert(&record).unwrap();
        (jti, key)
    }

    async fn within_20s(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..1000 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("not in time: {what}");
    }

    /// Commands that run when the token is revoked end, also one whose output
    /// the client does not take.
    #[tokio::test]
    async fn revoking_a_token_ends_what_its_connection_runs() {
        let Some(tools) = tools() else { return };
        for flood in ["", "head -c 100000000 /dev/zero & "] {
            let runner = runner().await;
            let root = fake_root(runner.dir.path(), &tools);
            let (gone, key) = owned(&runner, &root);
            let handle = runner.connect("mine", &key).await;
            let mut channel = handle.channel_open_session().await.unwrap();
            // Ends with its input, and leaves a mark.
            let command =
                format!("echo on; {flood}cat <&0 > /dev/null; echo off > /home/agent/ended");
            channel.exec(true, command).await.unwrap();
            while !matches!(channel.wait().await, Some(ChannelMsg::Data { .. })) {}
            tokio::time::sleep(Duration::from_millis(500)).await;
            let ended = runner.dir.path().join("mine-home/ended");
            assert!(!ended.exists());
            let bags = runner.state.tokens.jwt().unwrap();
            bags.revoke(&Token::administrative(), &gone).unwrap();
            recheck_logins();
            within_20s("the command ends", || ended.exists()).await;
        }
    }

    /// The connection waits for a channel that nobody reads, and must end all
    /// the same.
    #[tokio::test]
    async fn a_full_channel_does_not_keep_a_revoked_connection() {
        let deaf = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = u32::from(deaf.local_addr().unwrap().port());
        for forward in [true, false] {
            let runner = runner().await;
            let (gone, key) = owned(&runner, "/nix/store/none");
            serve(runner.dir.path(), "mine", port);
            let handle = runner.connect("mine", &key).await;
            let channel = if forward {
                handle
                    .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
                    .await
                    .unwrap()
            } else {
                // One that never says what it is for.
                handle.channel_open_session().await.unwrap()
            };
            let flood = vec![0u8; 32 * 1024 * 1024];
            let sent = tokio::time::timeout(Duration::from_secs(2), channel.data(&flood[..]));
            assert!(sent.await.is_err(), "it is full");
            let bags = runner.state.tokens.jwt().unwrap();
            bags.revoke(&Token::administrative(), &gone).unwrap();
            recheck_logins();
            within_20s("the connection ends", || handle.is_closed()).await;
        }
    }

    /// The new token has the key before it has the home.
    #[tokio::test]
    async fn a_login_waits_for_a_home_that_changes_hands() {
        let runner = runner().await;
        let (jti, key) = jwt_key(&runner, "one", &[scope::ACP, scope::SESSION_CREATE], None);
        let handing_over = crate::homes::HANDING_OVER.write().await;
        let handle = runner.connect("desk", &key).await;
        let channel = handle.channel_open_session().await.unwrap();
        channel.exec(true, "true").await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let registry = &runner.state.registry;
        assert!(registry.list().unwrap().is_empty());
        let mut spec = SessionSpec {
            name: Some(homes::home_name("desk", &jti)),
            ..spec_named("desk-env")
        };
        let home = registry.begin_home(&mut spec).unwrap().id;
        drop(handing_over);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let ids: Vec<String> = registry.list().unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(ids, [home]);
    }

    #[test]
    fn an_unbound_session_is_not_an_address() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = crate::test_support::test_state(dir.path());
        let record = state
            .registry
            .begin_unbound("u1", "nix", None, None)
            .unwrap();
        assert_eq!(record.status, SessionStatus::Unbound);
        assert!(addressed(&state, "u1").unwrap().is_none());
    }
}

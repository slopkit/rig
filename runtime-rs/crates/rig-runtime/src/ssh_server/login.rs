//! Login lifetime for SSH connections: public-key auth, the login record, the
//! periodic recheck, revocation, the connection's minted tokens and the
//! `rig-api` subsystem bridge.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{header, HeaderValue};
use axum::middleware::{self, Next};
use axum::Router;
use rig_runtime_core::tokens::Token;
use russh::server::{Auth, Msg, Session};
use russh::{Channel, ChannelId};
use tokio::sync::watch;

use super::address::target;
use super::{locked, Connection, Options, RigSsh, API_SUBSYSTEM};
use crate::cut_stream::CutStream;
use crate::AppState;

/// Accept connections on `listener`: authenticate with the runner key as the
/// host key and serve each connection until it ends.
pub(super) async fn serve_on(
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

/// Settles once the login no longer holds, and never when the client just left.
pub(super) async fn revoked(ended: &watch::Receiver<bool>) {
    if ended.clone().wait_for(|ended| *ended).await.is_err() {
        std::future::pending().await
    }
}

/// Copy between a channel and `other` until both are done or the login no longer
/// holds. The connection waits for whoever holds a full channel, so nothing else
/// may hold this one.
pub(super) async fn carry<S>(channel: Channel<Msg>, mut other: S, ended: watch::Receiver<bool>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut channel = channel.into_stream();
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut channel, &mut other) => {}
        () = revoked(&ended) => {}
    }
}

pub(super) fn revoke_minted(state: &AppState, minted: &Mutex<Vec<String>>) {
    for secret in locked(minted).drain(..) {
        state.tokens.revoke(&secret);
    }
}

/// A key and the token it logged in as.
#[derive(Clone)]
pub(super) struct Login {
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
    pub(super) fn current(&self, state: &AppState) -> Option<Token> {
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

pub(super) struct AbortOnDrop(tokio::task::JoinHandle<()>);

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
pub(super) fn recheck_logins() {
    TOKENS_CHANGED.notify_waiters();
}

impl Connection {
    /// The token of this connection, looked up again: a channel opened after a
    /// revocation gets nothing, even before the connection ends.
    pub(super) fn token(&self) -> Option<Token> {
        self.login.as_ref()?.current(&self.state)
    }
}

pub(super) fn auth_publickey_offered(state: &AppState, key: &russh::keys::PublicKey) -> Auth {
    match Login::of(state, key) {
        Some(_) => Auth::Accept,
        None => Auth::reject(),
    }
}

pub(super) fn auth_publickey(
    conn: &mut Connection,
    user: &str,
    key: &russh::keys::PublicKey,
) -> Auth {
    // Ownership of the key is proven by now; look it up again in case the
    // token was revoked between the offer and the signature.
    conn.login = Login::of(&conn.state, key);
    conn.user = user.to_string();
    conn._home = conn
        .login
        .as_ref()
        .map(|login| &login.token)
        .filter(|_| conn.state.registry.homes().agent(user).is_some())
        .and_then(|token| target(&conn.state, user, token))
        .map(|home| crate::home_service::connected(&conn.state, home));
    match conn.login {
        Some(_) => Auth::Accept,
        None => Auth::reject(),
    }
}

pub(super) fn auth_succeeded(conn: &mut Connection, session: &mut Session) {
    let Some(login) = conn.login.clone() else {
        return;
    };
    let (state, handle) = (conn.state.clone(), session.handle());
    let (minted, ended) = (conn.minted.clone(), conn.ended.clone());
    let channels = conn.channels.clone();
    let cutter = conn.cutter.take();
    conn._guard = Some(AbortOnDrop(tokio::spawn(async move {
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
}

pub(super) async fn subsystem(
    conn: &Connection,
    id: ChannelId,
    name: &str,
    session: &mut Session,
) -> Result<(), russh::Error> {
    let (Some(token), true) = (conn.token(), name == API_SUBSYSTEM) else {
        session.channel_failure(id)?;
        return Ok(());
    };
    let Some(pending) = locked(&conn.channels).remove(&id) else {
        session.channel_failure(id)?;
        return Ok(());
    };
    // The whole grant: a JWT's `agents` and the sessions it owns hold over
    // the API exactly as over its own bearer.
    let minted = conn.state.tokens.mint_grant(&token);
    locked(&conn.minted).push(minted.token.clone());
    session.channel_success(id)?;
    let app = with_bearer(conn.app.clone(), &minted.token);
    // A request's handler may keep its end for as long as it likes.
    let (near, far) = tokio::io::duplex(API_BUFFER);
    tokio::spawn(carry(pending.channel, far, conn.ended.subscribe()));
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rig_runtime_core::homes;
    use rig_runtime_core::session::{SessionSpec, SessionStatus};
    use rig_runtime_core::tokens::scope;
    use russh::keys::PrivateKeyWithHashAlg;
    use russh::{client, ChannelMsg};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::ssh_server::test_support::*;
    use crate::test_support::spec_named;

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
}

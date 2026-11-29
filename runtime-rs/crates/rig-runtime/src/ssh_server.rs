//! The built-in SSH server (`RIG_SSH_LISTEN`, opt-in).
//!
//! It exists so a runner needs no sshd and no `rig` on a host PATH: the host
//! key is the runner identity (the same key `/.well-known/rig` names), a client
//! logs in with an SSH public key bound to one of its durable tokens
//! (`POST /v1/ssh-keys`), and the `rig-api` subsystem is the runtime's HTTP API
//! over that channel, carrying the token's scopes and nothing more. That is what
//! `rig … --runtime ssh://host:port` speaks after its probe finds it.

use std::collections::HashMap;
use std::sync::Arc;

use axum::http::{header, HeaderValue};
use axum::middleware::{self, Next};
use axum::Router;
use rig_runtime_core::tokens::{Token, TokenSpec, TokenStore};
use russh::server::{Auth, Handler, Msg, Server, Session};
use russh::{Channel, ChannelId};

/// The subsystem a client asks for to reach the API.
pub(crate) const API_SUBSYSTEM: &str = "rig-api";

/// Listen on `addr` until the process exits.
pub(crate) async fn serve(
    addr: String,
    identity: &rig_core::runner::RunnerIdentity,
    tokens: Arc<TokenStore>,
    app: Router,
) -> Result<(), String> {
    let pem = identity
        .private_key()
        .to_openssh(ssh_key::LineEnding::LF)
        .map_err(|e| e.to_string())?;
    let host_key = russh::keys::PrivateKey::from_openssh(pem.as_bytes())
        .map_err(|e| format!("the runner key is not a usable SSH host key: {e}"))?;
    let config = russh::server::Config {
        keys: vec![host_key],
        methods: russh::MethodSet::from(&[russh::MethodKind::PublicKey][..]),
        auth_rejection_time: std::time::Duration::from_millis(500),
        auth_rejection_time_initial: Some(std::time::Duration::ZERO),
        keepalive_interval: Some(std::time::Duration::from_secs(30)),
        inactivity_timeout: None,
        nodelay: true,
        ..Default::default()
    };
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    tracing::info!("ssh listening on {addr}");
    let mut server = RigSsh { tokens, app };
    server
        .run_on_socket(Arc::new(config), &listener)
        .await
        .map_err(|e| e.to_string())
}

#[derive(Clone)]
struct RigSsh {
    tokens: Arc<TokenStore>,
    app: Router,
}

impl Server for RigSsh {
    type Handler = Connection;

    fn new_client(&mut self, _peer: Option<std::net::SocketAddr>) -> Connection {
        Connection {
            tokens: self.tokens.clone(),
            app: self.app.clone(),
            token: None,
            channels: HashMap::new(),
            minted: Vec::new(),
        }
    }
}

struct Connection {
    tokens: Arc<TokenStore>,
    app: Router,
    /// What the client logged in as.
    token: Option<Token>,
    channels: HashMap<ChannelId, Channel<Msg>>,
    /// In-memory tokens handed to this connection's API channels.
    minted: Vec<String>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        for secret in &self.minted {
            self.tokens.revoke(secret);
        }
    }
}

impl Connection {
    fn known(&self, key: &russh::keys::PublicKey) -> Option<Token> {
        let line = key.to_openssh().ok()?;
        self.tokens.ssh_key_token(&line)
    }
}

impl Handler for Connection {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        key: &russh::keys::PublicKey,
    ) -> Result<Auth, Self::Error> {
        Ok(match self.known(key) {
            Some(_) => Auth::Accept,
            None => Auth::reject(),
        })
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: &russh::keys::PublicKey,
    ) -> Result<Auth, Self::Error> {
        // Ownership of the key is proven by now; look it up again in case the
        // token was revoked between the offer and the signature.
        self.token = self.known(key);
        Ok(match self.token {
            Some(_) => Auth::Accept,
            None => Auth::reject(),
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.channels.insert(channel.id(), channel);
        Ok(true)
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let (Some(token), true) = (self.token.clone(), name == API_SUBSYSTEM) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        let Some(channel) = self.channels.remove(&id) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        let minted = self.tokens.mint(TokenSpec {
            session_id: token.session_id.clone(),
            scopes: token.scopes.clone(),
            ttl_ms: 0,
            one_time: false,
        });
        self.minted.push(minted.token.clone());
        session.channel_success(id)?;
        let app = with_bearer(self.app.clone(), &minted.token);
        tokio::spawn(async move {
            let io = hyper_util::rt::TokioIo::new(channel.into_stream());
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
        refuse_interactive(id, session)
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        _data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        refuse_interactive(id, session)
    }
}

/// A plain `ssh runner` lands here: say what this server is for.
fn refuse_interactive(id: ChannelId, session: &mut Session) -> Result<(), russh::Error> {
    session.channel_success(id)?;
    let message = "this is a rig runner, not a shell. Use it from rig: \
                   `rig session list --runtime ssh://<host>:<port>`, \
                   `rig shell <session> --runtime ssh://…`\r\n";
    session.extended_data(id, 1, message.as_bytes().to_vec().into())?;
    session.exit_status_request(id, 2)?;
    session.eof(id)?;
    session.close(id)?;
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

/// What `/.well-known/rig` advertises: `RIG_SSH_PUBLIC`, else the listen port
/// on the public host (or on no host, for the client to fill in).
pub(crate) fn advertised() -> Option<String> {
    if let Ok(public) = std::env::var("RIG_SSH_PUBLIC") {
        if !public.is_empty() {
            return Some(public);
        }
    }
    let listen = std::env::var("RIG_SSH_LISTEN")
        .ok()
        .filter(|v| !v.is_empty())?;
    let port = listen.rsplit(':').next()?.to_string();
    let host = std::env::var("RIG_PUBLIC_URL")
        .ok()
        .and_then(|url| url::Url::parse(&url).ok())
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    Some(format!("{host}:{port}"))
}

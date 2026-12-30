//! One JSON-RPC conversation with the runtime's `/v1/acp` WebSocket.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::{StatusCode, Upgraded};
use serde_json::{json, Value};
use tokio::time::{interval_at, timeout, timeout_at, Instant, Interval, MissedTickBehavior};
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::error::{outcome, Error, Result};
use crate::Client;

/// Proxies close a connection that is silent for longer.
const PING_EVERY: Duration = Duration::from_secs(20);
/// With nothing at all for this long after a ping, the runtime is gone.
const SILENT: Duration = Duration::from_secs(50);
const SEND: Duration = Duration::from_secs(60);

/// An open connection. [`Acp::next`] and [`Acp::call`] keep it alive while
/// they wait.
pub struct Acp {
    socket: WebSocketStream<Upgraded>,
    last_id: u64,
    ping: Interval,
    /// When the first ping went out that nothing came after.
    unanswered: Option<Instant>,
}

impl Client {
    /// Connect to `/v1/acp` and introduce the program by name and version.
    pub async fn acp(&self, name: &str, version: &str) -> Result<Acp> {
        let key = generate_key();
        let request = self
            .http
            .get(self.at("acp"))
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", &key);
        // Not reqwest's timeout: that would go on for the open connection.
        let response = timeout(self.timeout, self.authorized(request).send())
            .await
            .map_err(|_| Error::Connect(format!("no answer within {:?}", self.timeout)))?
            .map_err(Error::connect)?;
        let status = response.status();
        if status != StatusCode::SWITCHING_PROTOCOLS {
            let body = timeout(self.timeout, response.text()).await;
            return Err(Error::Status {
                status: status.as_u16(),
                body: body.ok().and_then(|text| text.ok()).unwrap_or_default(),
            });
        }
        let accepted = response.headers().get("sec-websocket-accept");
        if accepted.is_none_or(|a| a.as_bytes() != derive_accept_key(key.as_bytes()).as_bytes()) {
            return Err(Error::Unreadable("this is no WebSocket".to_string()));
        }
        let io = response.upgrade().await.map_err(Error::connect)?;
        let mut ping = interval_at(Instant::now() + PING_EVERY, PING_EVERY);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut acp = Acp {
            socket: WebSocketStream::from_raw_socket(io, Role::Client, None).await,
            last_id: 0,
            ping,
            unanswered: None,
        };
        let about = json!({
            "protocolVersion": 1,
            "clientInfo": {"name": name, "version": version},
            "clientCapabilities": {},
        });
        acp.call("initialize", about, self.timeout, |_| {}).await?;
        Ok(acp)
    }
}

impl Acp {
    /// Send a request and wait for its answer's `result`, `limit` at most.
    /// Notifications that arrive before it go to `on_message`. A request of the
    /// runtime is refused, or what it asks for would wait for ever; to answer
    /// them use [`Acp::request`] and [`Acp::next`].
    pub async fn call(
        &mut self,
        method: &str,
        params: Value,
        limit: Duration,
        mut on_message: impl FnMut(&Value),
    ) -> Result<Value> {
        let deadline = Instant::now() + limit;
        let id = self.request(method, params).await?;
        loop {
            let message = timeout_at(deadline, self.next()).await.map_err(|_| {
                let method = method.to_string();
                Error::NoAnswer { method, limit }
            })??;
            match (message["method"].is_string(), message.get("id")) {
                (false, Some(answered)) if *answered == json!(id) => return outcome(message),
                (true, Some(_)) => self.refuse(&message).await?,
                (true, None) => on_message(&message),
                _ => {}
            }
        }
    }

    /// Send a request without waiting. Its answer comes from [`Acp::next`],
    /// under the id returned here.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        Ok(id)
    }

    /// Answer a request of the runtime with "not supported".
    pub async fn refuse(&mut self, request: &Value) -> Result<()> {
        let error = json!({"code": -32601, "message": "not supported"});
        self.send(&json!({"jsonrpc": "2.0", "id": request["id"], "error": error}))
            .await
    }

    pub async fn send(&mut self, message: &Value) -> Result<()> {
        self.write(Message::text(message.to_string())).await
    }

    /// The next JSON-RPC message. Nothing is lost when the future is dropped
    /// before it is done, as in `tokio::select!`.
    pub async fn next(&mut self) -> Result<Value> {
        loop {
            let frame = tokio::select! {
                // First what is there already: a pong may wait behind it.
                biased;
                frame = self.socket.next() => frame,
                _ = self.ping.tick() => {
                    let since = *self.unanswered.get_or_insert_with(Instant::now);
                    if since.elapsed() > SILENT {
                        return Err(Error::Broken("it was silent for too long".to_string()));
                    }
                    self.write(Message::Ping(Default::default())).await?;
                    continue;
                }
            };
            self.unanswered = None;
            match frame {
                Some(Ok(Message::Text(text))) => {
                    return serde_json::from_str(&text)
                        .map_err(|e| Error::Unreadable(e.to_string()))
                }
                Some(Ok(Message::Close(_))) | None => {
                    return Err(Error::Broken("the runtime closed it".to_string()))
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(Error::Broken(e.to_string())),
            }
        }
    }

    pub async fn close(mut self) {
        let _ = timeout(Duration::from_secs(1), self.socket.close(None)).await;
    }

    async fn write(&mut self, frame: Message) -> Result<()> {
        timeout(SEND, self.socket.send(frame))
            .await
            .map_err(|_| Error::Broken("it takes nothing any more".to_string()))?
            .map_err(|e| Error::Broken(e.to_string()))
    }
}

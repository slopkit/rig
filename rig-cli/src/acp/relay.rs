//! ACP relay: an editor's stdio agent on one side, the runtime's ACP WebSocket
//! on the other.
//!
//! Frames pass through unchanged except for request ids that the runtime sends
//! to the client (permission prompts and the like). Those are renumbered so they
//! cannot collide with ids the client chose, and the client's response is
//! translated back. Everything else, including methods the runtime does not
//! implement, reaches the runtime and fails there, in its own words.
//!
//! Two methods are answered here:
//!
//! - `initialize`, because the editor's capabilities describe the editor, not
//!   the runtime, and the runtime handshake happens on its own.
//! - `session/new` in pinned mode (`--session`), where the proxy serves one
//!   existing session instead of creating one, then replays its transcript.

use std::collections::HashMap;

use futures_util::StreamExt;
use rig_core::core::error::RigError;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio_tungstenite::tungstenite::Message;

use crate::runtime::attach::connect_ws_path;
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::RuntimeEndpoint;
use rig_core::session_wire::SessionFsView;

/// The proxy names itself in `agentInfo`, with the agent when `--agent` pins one.
const AGENT_NAME: &str = "rig";

/// Prefix for request ids this proxy invents for runtime-to-client requests.
const RELAY_ID_PREFIX: &str = "rig-relay-";

pub struct RelayOptions<'a> {
    /// Agent image the runtime session runs. `None` leaves it to the editor: the
    /// runtime offers its agents as the session's `model` option, or reads
    /// `_meta.rig.agent` when the editor sends one.
    pub agent: Option<&'a str>,
    /// Pin the proxy to one existing session (`--session`).
    pub session: Option<&'a str>,
    /// How the runtime holds the files. `None` leaves it to the runtime, which
    /// binds the client path when it can.
    pub workdir: Option<Value>,
    /// File synchronization, for a runtime that does not share this machine.
    pub sync: Option<std::sync::Arc<dyn crate::sync::SyncControl>>,
    pub version: &'a str,
}

struct Relay {
    options: RelayOptionsOwned,
    /// Runtime request id to the id the client sees.
    to_client: HashMap<String, String>,
    /// Client-visible id back to the runtime's own id, keeping its JSON type.
    to_runtime: HashMap<String, Value>,
    next_relay_id: u64,
    /// `session/load` requests this proxy issued for a pinned replay, so their
    /// responses are not forwarded as if the editor had asked.
    internal_requests: HashMap<String, ()>,
    next_internal_id: u64,
    /// The pinned session id and editor cwd while the replay answer, which
    /// carries the runtime paths, is outstanding.
    pending_pinned_sync: Option<(String, String)>,
    /// The pinned session id, once the runtime has answered for it.
    pinned_id: Option<String>,
    /// Forwarded `session/new` requests, waiting for the runtime to name their
    /// session: request id (as JSON text) → the editor's cwd. Keyed because a
    /// workspace can create two threads at once.
    pending_new: HashMap<String, String>,
    /// Session id → the editor cwd it was opened for, so the paths a runtime
    /// reports later can start file sync.
    session_cwd: HashMap<String, String>,
    /// Whether the pinned transcript was requested already.
    pinned_replayed: bool,
}

struct RelayOptionsOwned {
    agent: Option<String>,
    workdir: Option<Value>,
    sync: Option<std::sync::Arc<dyn crate::sync::SyncControl>>,
    version: String,
}

impl Relay {
    fn new(options: RelayOptions<'_>) -> Self {
        Self {
            options: RelayOptionsOwned {
                agent: options.agent.map(str::to_string),
                workdir: options.workdir.clone(),
                sync: options.sync.clone(),
                version: options.version.to_string(),
            },
            to_client: HashMap::new(),
            to_runtime: HashMap::new(),
            next_relay_id: 1,
            internal_requests: HashMap::new(),
            next_internal_id: 1,
            pending_pinned_sync: None,
            pinned_id: None,
            pending_new: HashMap::new(),
            session_cwd: HashMap::new(),
            pinned_replayed: false,
        }
    }

    /// The answer to `initialize`, which the editor asked of *this process*.
    ///
    /// The proxy speaks v1 whatever the editor asks for. T3 Code prefers the v2
    /// preview and negotiates down when the agent answers v1.
    fn initialize_response(&self, request: &Value) -> Value {
        let protocol = json!(1);
        let mut agent_name = AGENT_NAME.to_string();
        if let Some(agent) = &self.options.agent {
            agent_name = format!("{AGENT_NAME} {agent}");
        }
        let capabilities = json!({
            "loadSession": true,
            // The proxy accepts an image block and turns it into an uploaded
            // file path (see `prompt_blocks`). An editor checks this flag
            // before it will attach an image at all, so leaving it out hides
            // that path.
            "promptCapabilities": { "image": true },
            // Closing stops a session this proxy created and keeps it
            // loadable; one started elsewhere keeps running.
            "sessionCapabilities": { "list": {}, "close": {} },
        });
        json!({
            "jsonrpc": "2.0",
            "id": request.get("id").cloned().unwrap_or(Value::Null),
            "result": {
                "protocolVersion": protocol,
                "agentCapabilities": capabilities,
                "agentInfo": {
                    "name": agent_name,
                    // Without `--agent` the session's `model` option names the
                    // agent, so the provider is just rig.
                    "title": match &self.options.agent {
                        Some(agent) => format!("rig ({agent})"),
                        None => AGENT_NAME.to_string(),
                    },
                    "version": self.options.version,
                },
            },
        })
    }

    /// Hand a client frame to the runtime, after the edits the proxy owns.
    fn outbound(&mut self, frame: &Value) -> Option<Value> {
        let method = frame.get("method").and_then(|method| method.as_str());

        // A response to a request the runtime sent us: put the original id back.
        if method.is_none() {
            let id = frame.get("id").and_then(Value::as_str).unwrap_or_default();
            if let Some(original) = self.to_runtime.remove(id) {
                self.to_client.remove(&original.to_string());
                let mut rewritten = frame.clone();
                rewritten["id"] = original;
                return Some(rewritten);
            }
            return Some(frame.clone());
        }

        match method {
            Some("session/new") => Some(self.outbound_new_session(frame)),
            _ => Some(frame.clone()),
        }
    }

    /// Whether this frame answers a request the proxy made for itself.
    ///
    /// Those answers never reach the editor: it never sent the request, so an
    /// unknown id is all it would see.
    fn answers_internal_request(&mut self, frame: &Value) -> bool {
        frame
            .get("id")
            .and_then(Value::as_str)
            .map(|id| self.internal_requests.remove(id).is_some())
            .unwrap_or(false)
    }

    /// The session, editor cwd, and runtime filesystem a pinned replay carried.
    ///
    /// A pinned session's `session/load` answer is where a token that cannot
    /// read sessions learns where the files live.
    fn pinned_sync_from(&mut self, frame: &Value) -> Option<(String, String, SessionFsView)> {
        let (session, cwd) = self.pending_pinned_sync.take()?;
        let fs = rig_fs_from(frame.get("result"))?;
        Some((session, cwd, fs))
    }

    /// Pinned mode serves one existing session, so the proxy answers
    /// `session/new` itself instead of asking the runtime to create anything.
    ///
    /// `session` is the runtime's own id, resolved from the name `--session`
    /// pinned (see [`pinned_session`]).
    fn pinned_new_response(&mut self, frame: &Value, session: &str) -> Value {
        self.pinned_id = Some(session.to_string());
        json!({
            "jsonrpc": "2.0",
            "id": frame.get("id").cloned().unwrap_or(Value::Null),
            "result": { "sessionId": session },
        })
    }

    fn outbound_new_session(&mut self, frame: &Value) -> Value {
        let mut outbound = frame.clone();
        let agent = self.options.agent.clone();
        let cwd = outbound
            .pointer("/params/cwd")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // A runtime on another machine cannot see this machine's paths, so it
        // gets a persistent workdir per project and Autobahn keeps that
        // directory in step with the editor's copy. A local runtime binds the
        // path in place, which keeps edits where the editor expects them.
        let workdir = self.options.workdir.clone().or_else(|| {
            if self.options.sync.is_some() && !cwd.is_empty() {
                Some(default_workdir(&cwd))
            } else {
                None
            }
        });
        if agent.is_none() && workdir.is_none() {
            return outbound;
        }
        let params = outbound
            .as_object_mut()
            .and_then(|object| object.get_mut("params"))
            .and_then(Value::as_object_mut);
        if let Some(params) = params {
            let meta = params.entry("_meta").or_insert_with(|| json!({}));
            if let Some(meta) = meta.as_object_mut() {
                let rig = meta.entry("rig").or_insert_with(|| json!({}));
                if let Some(rig) = rig.as_object_mut() {
                    if let Some(agent) = agent {
                        rig.insert("agent".to_string(), json!(agent));
                    }
                    if let Some(workdir) = workdir {
                        // Never overwrite what the editor chose.
                        rig.entry("workdir").or_insert(workdir);
                    }
                }
            }
        }
        outbound
    }

    /// Remember a forwarded `session/new`, so the answer can start file sync.
    fn note_new_session(&mut self, request: &Value, forwarded: &Value) {
        let Some(id) = request.get("id") else { return };
        if forwarded.get("method").and_then(Value::as_str) != Some("session/new") {
            return;
        }
        let cwd = request
            .get("params")
            .and_then(|params| params.get("cwd"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        self.pending_new.insert(id.to_string(), cwd);
    }

    /// The session id a `session/new` answer names, if this is that answer,
    /// with the runtime filesystem the answer carries.
    fn take_new_session(
        &mut self,
        frame: &Value,
    ) -> Option<(String, String, Option<SessionFsView>)> {
        if frame.get("method").is_some() {
            return None;
        }
        let id = frame.get("id")?;
        let cwd = self.pending_new.remove(&id.to_string())?;
        let session = frame
            .get("result")
            .and_then(|result| result.get("sessionId"))
            .and_then(Value::as_str)?
            .to_string();
        let fs = rig_fs_from(frame.get("result"));
        self.session_cwd.insert(session.clone(), cwd.clone());
        Some((session, cwd, fs))
    }

    /// A frame from the runtime, ready for the editor.
    fn inbound(&mut self, mut frame: Value) -> Option<Value> {
        let method = frame
            .get("method")
            .and_then(|method| method.as_str())
            .map(str::to_string);
        if method.is_none() {
            return Some(frame);
        }
        if frame.get("id").is_none() {
            // Notification: pass through unchanged.
            return Some(frame);
        }
        let original = frame["id"].clone();
        let original_key = original.to_string();
        let relayed = format!("{RELAY_ID_PREFIX}{}", self.next_relay_id);
        self.next_relay_id += 1;
        self.to_client.insert(original_key, relayed.clone());
        self.to_runtime.insert(relayed.clone(), original);
        frame["id"] = Value::String(relayed);
        Some(frame)
    }

    /// Ask the runtime for a pinned session's transcript. The editor already has
    /// the id from the `session/new` answer, so the replay can stream now.
    fn pinned_replay_request(&mut self, session: &str) -> Value {
        let id = format!("{RELAY_ID_PREFIX}internal-{}", self.next_internal_id);
        self.next_internal_id += 1;
        self.internal_requests.insert(id.clone(), ());
        self.pinned_replayed = true;
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/load",
            "params": { "sessionId": session },
        })
    }

    /// The agent the runtime handshake should advertise.
    fn runtime_initialize(&self) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": "rig-initialize",
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {},
            },
        })
    }
}

/// Run the relay until the editor closes stdin.
pub async fn run<R, W>(
    endpoint: &RuntimeEndpoint,
    options: RelayOptions<'_>,
    input: R,
    mut output: W,
) -> Result<(), RigError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let pinned = options.session.map(str::to_string);
    let ws = connect_ws_path(endpoint, "/v1/acp").await?;
    let client = RuntimeClient::new(endpoint.clone())?;
    let mut relay = Relay::new(options);
    let sync = relay.options.sync.clone();

    // One writer task owns the sink, so outbound frames and the keepalive share
    // it. Cloudflare fronts the hosted runtime and drops a WebSocket that sends
    // nothing for about 100 seconds, which is exactly what an ACP connection does
    // while it waits for an editor.
    let (mut sink, mut stream) = ws.split();
    let (outbound, mut out_rx) = tokio::sync::mpsc::channel::<Message>(64);
    let _writer = tokio::spawn(async move {
        use futures_util::SinkExt;
        let period = ping_interval();
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                message = out_rx.recv() => match message {
                    Some(message) => {
                        if sink.send(message).await.is_err() {
                            return;
                        }
                    }
                    None => return,
                },
                _ = ticker.tick() => {
                    if sink.send(Message::Ping(Vec::new())).await.is_err() {
                        return;
                    }
                }
            }
        }
    });
    outbound
        .send(Message::Text(relay.runtime_initialize().to_string()))
        .await
        .map_err(|_| RigError::new("acp: cannot reach the runtime"))?;

    let mut lines = BufReader::new(input).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line.map_err(|e| RigError::new(format!("acp: stdin: {e}")))? else {
                    break;
                };
                if line.trim().is_empty() {
                    continue;
                }
                let mut frame: Value = match serde_json::from_str(&line) {
                    Ok(frame) => frame,
                    Err(err) => {
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": Value::Null,
                            "error": { "code": -32700, "message": format!("invalid JSON: {err}") },
                        });
                        write_frame(&mut output, &reply).await?;
                        continue;
                    }
                };
                if frame.get("method").and_then(Value::as_str) == Some("initialize") {
                    let response = relay.initialize_response(&frame);
                    write_frame(&mut output, &response).await?;
                    continue;
                }
                // Pinned mode answers `session/new` itself, then asks the
                // runtime for the transcript. The editor learns the id from the
                // answer, so the replay has to come after it.
                let pinned_new = pinned.is_some()
                    && frame.get("method").and_then(Value::as_str) == Some("session/new");
                if pinned_new {
                    let pinned = pinned.clone().unwrap_or_default();
                    match pinned_session(&client, &pinned).await {
                        Ok((session, fs)) => {
                            let cwd = frame
                                .pointer("/params/cwd")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            let response = relay.pinned_new_response(&frame, &session);
                            write_frame(&mut output, &response).await?;
                            if let Some(cwd) = cwd.as_deref() {
                                relay.session_cwd.insert(session.clone(), cwd.to_string());
                            }
                            match (fs, cwd) {
                                // A runtime that answered over HTTP already told
                                // us where the files are.
                                (Some(fs), Some(cwd)) => {
                                    start_sync_with(&sync, &session, &cwd, &fs)
                                }
                                // A session-scoped token cannot read sessions;
                                // the replay answer carries the paths instead.
                                (None, Some(cwd)) => {
                                    relay.pending_pinned_sync = Some((session.clone(), cwd))
                                }
                                _ => {}
                            }
                            if let Some(session) = relay.pinned_id.clone() {
                                let request = relay.pinned_replay_request(&session);
                                send(&outbound, &request).await?;
                            }
                        }
                        Err(err) => {
                            // A pinned session that cannot be opened must fail
                            // the editor's `session/new`; answering with an id
                            // that no prompt can reach only hides the problem
                            // until the first turn.
                            eprintln!("rig acp: {err}");
                            let reply = json!({
                                "jsonrpc": "2.0",
                                "id": frame.get("id").cloned().unwrap_or(Value::Null),
                                "error": { "code": -32602, "message": err.message },
                            });
                            write_frame(&mut output, &reply).await?;
                        }
                    }
                    continue;
                }
                if frame.get("method").and_then(Value::as_str) == Some("session/prompt") {
                    match prompt_blocks(&mut frame, &client).await {
                        Ok(()) => {}
                        Err(err) => {
                            // An attachment that could not be delivered must
                            // fail the prompt, not disappear.
                            let reply = json!({
                                "jsonrpc": "2.0",
                                "id": frame.get("id").cloned().unwrap_or(Value::Null),
                                "error": { "code": -32603, "message": err.message },
                            });
                            write_frame(&mut output, &reply).await?;
                            continue;
                        }
                    }
                }
                let Some(outgoing) = relay.outbound(&frame) else {
                    continue;
                };
                relay.note_new_session(&frame, &outgoing);
                send(&outbound, &outgoing).await?;
            }
            incoming = stream.next() => {
                let Some(message) = incoming else { break };
                let message = message.map_err(|e| RigError::new(format!("acp: runtime: {e}")))?;
                let tokio_tungstenite::tungstenite::Message::Text(text) = message else {
                    continue;
                };
                let frame: Value = match serde_json::from_str(&text) {
                    Ok(frame) => frame,
                    Err(_) => continue,
                };
                // The runtime handshake answer is this proxy's business.
                if frame.get("id").and_then(Value::as_str) == Some("rig-initialize") {
                    if let Some(error) = frame.get("error") {
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("initialize failed");
                        return Err(RigError::new(format!("acp: runtime: {message}")));
                    }
                    continue;
                }
                // A create that finished after `session/new` answered reports
                // where the files went; that is what sync needs.
                if let Some((session, fs)) = session_fs_update(&frame) {
                    if let Some(cwd) = relay.session_cwd.get(session) {
                        start_sync_with(&sync, session, cwd, &fs);
                    }
                }
                // Answers to requests the proxy made for itself never reach the
                // editor. A pinned replay is where a scoped token learns the
                // session's paths.
                if relay.answers_internal_request(&frame) {
                    if let Some((session, cwd, fs)) = relay.pinned_sync_from(&frame) {
                        start_sync_with(&sync, &session, &cwd, &fs);
                    }
                    continue;
                }
                let created = relay.take_new_session(&frame);
                if let Some(ready) = relay.inbound(frame) {
                    write_frame(&mut output, &ready).await?;
                }
                // A `session/new` answer carries no paths: the create runs
                // after it answered, and the `_rig/session_fs` notification
                // brings them. Reading the session here would fail for the
                // session-scoped token an `rig acp --link` run holds.
                if let Some((session, cwd, Some(fs))) = created {
                    start_sync_with(&sync, &session, &cwd, &fs);
                }
            }
        }
    }
    if let Some(sync) = &sync {
        sync.stopped();
    }
    Ok(())
}

/// A persistent workdir for an editor project on a runtime that cannot see the
/// editor's paths.
fn default_workdir(cwd: &str) -> Value {
    json!({ "kind": "persistent", "name": project_workdir_name(cwd) })
}

/// A stable, single-segment workdir name for an editor project.
///
/// Stable so reopening the same project reuses the files Autobahn already
/// synced, and unique per absolute path so two projects named the same do not
/// share a directory. The hash is FNV-1a rather than `DefaultHasher`, whose key
/// is not guaranteed across builds.
pub(crate) fn project_workdir_name(cwd: &str) -> String {
    let path = cwd.trim_end_matches('/');
    let base = path
        .rsplit('/')
        .find(|segment| !segment.is_empty())
        .unwrap_or("project");
    let mut cleaned = String::new();
    for character in base.chars() {
        if cleaned.len() >= 32 {
            break;
        }
        if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
            cleaned.push(character.to_ascii_lowercase());
        } else if !cleaned.ends_with('-') {
            cleaned.push('-');
        }
    }
    let cleaned = cleaned.trim_matches('-');
    let base = if cleaned.is_empty() {
        "project"
    } else {
        cleaned
    };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("t3-{base}-{:08x}", hash as u32)
}

/// The filesystem a runtime answered with, carried in `_meta.rig`.
///
/// The proxy starts its file sync from this, so it never has to read the
/// session over HTTP — which a session-scoped token cannot do.
fn rig_fs_from(result: Option<&Value>) -> Option<SessionFsView> {
    serde_json::from_value(result?.get("_meta")?.get("rig")?.clone()).ok()
}

/// The `_rig/session_fs` notification a runtime sends when a create settles.
fn session_fs_update(frame: &Value) -> Option<(&str, SessionFsView)> {
    if frame.get("method").and_then(Value::as_str) != Some("_rig/session_fs") {
        return None;
    }
    let params = frame.get("params")?;
    let session = params.get("sessionId").and_then(Value::as_str)?;
    let fs: SessionFsView = serde_json::from_value(params.clone()).ok()?;
    Some((session, fs))
}

/// Keep a session's files in step with the editor's project, from paths the
/// runtime already reported.
///
/// A session whose guest path is somewhere else has its own idea of the files,
/// and mirroring a project into it would be a surprise, so that case is left
/// alone with one line.
fn start_sync_with(
    sync: &Option<std::sync::Arc<dyn crate::sync::SyncControl>>,
    session: &str,
    client_cwd: &str,
    fs: &SessionFsView,
) {
    let Some(sync) = sync else { return };
    match fs.guest_workdir.as_deref() {
        Some(guest) if guest != client_cwd => eprintln!(
            "rig acp: session {session} keeps its files at {guest}, not {client_cwd}; not syncing"
        ),
        _ => sync.session_started(session, client_cwd, &fs.workdir_host_path),
    }
}

/// The runtime id of the session `--session` pinned, with its filesystem when
/// the runtime will tell this token about it.
///
/// `--session` takes a name (`review-mr-42`) or an id. Answering with the id
/// keeps the editor's thread keyed the way `session/list` reports it, and a
/// name the runtime does not have fails here, at `session/new`, where the
/// editor can show it, instead of at the first prompt.
///
/// A token scoped to a single session cannot read sessions over HTTP. The
/// runtime resolves a name on `session/load` and `session/prompt` itself, so
/// that token keeps the name it was given; the filesystem then arrives in the
/// load answer's `_meta.rig`.
async fn pinned_session(
    client: &RuntimeClient,
    pinned: &str,
) -> Result<(String, Option<SessionFsView>), RigError> {
    match client.find(pinned).await {
        // A recycled session starts over on the runtime's `session/load`, in a
        // fresh home whose paths arrive as `_rig/session_fs`.
        Ok(Some(record)) if record.status == "recycled" => Ok((record.id, None)),
        Ok(Some(record)) => Ok((record.id, record.fs)),
        Ok(None) => Err(RigError::new(format!(
            "no session named '{pinned}' on the runtime; \
             check the name with `rig session list`"
        ))),
        Err(_) => Ok((pinned.to_string(), None)),
    }
}

/// Hand a frame to the runtime.
async fn send(
    outbound: &tokio::sync::mpsc::Sender<Message>,
    frame: &Value,
) -> Result<(), RigError> {
    outbound
        .send(Message::Text(frame.to_string()))
        .await
        .map_err(|_| RigError::new("acp: the runtime connection closed"))
}

/// How often the proxy pings the runtime: long enough to be free, short enough
/// that a proxy with a ~100 second idle timeout never sees silence.
fn ping_interval() -> std::time::Duration {
    std::env::var("RIG_ACP_PING_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(std::time::Duration::from_millis)
        .unwrap_or(std::time::Duration::from_secs(30))
}

/// Rewrite a prompt's content blocks into text the runtime can hand the agent.
///
/// The runtime reads text blocks only. A resource link becomes its path, and an
/// image is uploaded into the session home and named by the path it landed on,
/// so the agent opens a real file instead of receiving bytes it cannot see.
async fn prompt_blocks(frame: &mut Value, client: &RuntimeClient) -> Result<(), RigError> {
    let Some(params) = frame.get_mut("params").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let session = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let Some(blocks) = params.get_mut("prompt").and_then(Value::as_array_mut) else {
        return Ok(());
    };

    let mut rewritten: Vec<Value> = Vec::with_capacity(blocks.len());
    let mut changed = false;
    for block in blocks.iter() {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => rewritten.push(block.clone()),
            Some("resource_link") => {
                let path = block
                    .get("uri")
                    .and_then(Value::as_str)
                    .map(|uri| uri.strip_prefix("file://").unwrap_or(uri))
                    .unwrap_or_default()
                    .to_string();
                if path.is_empty() {
                    eprintln!("rig acp: dropping a resource link without a path");
                    changed = true;
                    continue;
                }
                rewritten.push(json!({ "type": "text", "text": path }));
                changed = true;
            }
            Some("image") => {
                let mime = block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("image/png");
                let data = block
                    .get("data")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let Some(bytes) = decode_base64(data) else {
                    return Err(RigError::new("acp: image block was not valid base64"));
                };
                let name = format!("images/{}.{}", uuid::Uuid::new_v4(), image_extension(mime));
                let path = client.upload_file(&session, &name, bytes).await?;
                rewritten.push(json!({
                    "type": "text",
                    "text": format!("Image attached by the editor: {path}"),
                }));
                changed = true;
            }
            other => {
                eprintln!(
                    "rig acp: dropping an unsupported prompt block ({}); \
                     the agent would not receive it",
                    other.unwrap_or("missing type")
                );
                changed = true;
            }
        }
    }
    if changed {
        *blocks = rewritten;
    }
    Ok(())
}

fn image_extension(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "png",
    }
}

/// Standard base64, tolerating padding differences.
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut lookup = [255u8; 256];
    for (index, byte) in TABLE.iter().enumerate() {
        lookup[*byte as usize] = index as u8;
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        if byte == b'=' || byte == b'\n' || byte == b'\r' || byte == b' ' {
            continue;
        }
        let value = lookup[byte as usize];
        if value == 255 {
            return None;
        }
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

async fn write_frame<W: AsyncWrite + Unpin>(output: &mut W, frame: &Value) -> Result<(), RigError> {
    let mut line = frame.to_string();
    line.push('\n');
    output
        .write_all(line.as_bytes())
        .await
        .map_err(|e| RigError::new(format!("acp: stdout: {e}")))?;
    output
        .flush()
        .await
        .map_err(|e| RigError::new(format!("acp: stdout: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relay(session: Option<&str>) -> Relay {
        Relay::new(RelayOptions {
            agent: Some("deepwriter"),
            session,
            workdir: None,
            sync: None,
            version: "1.2.3",
        })
    }

    /// A relay for a runtime on another machine: `sync` is set exactly when the
    /// endpoint is remote.
    struct NoSync;

    impl crate::sync::SyncControl for NoSync {
        fn session_started(&self, _session: &str, _local: &str, _remote: &str) {}
        fn stopped(&self) {}
    }

    fn remote_relay(workdir: Option<Value>) -> Relay {
        Relay::new(RelayOptions {
            agent: Some("deepwriter"),
            session: None,
            workdir,
            sync: Some(std::sync::Arc::new(NoSync)),
            version: "1.2.3",
        })
    }

    #[test]
    fn initialize_is_answered_locally_with_v1_capabilities() {
        let relay = relay(None);
        let response = relay.initialize_response(&json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "initialize",
            "params": { "protocolVersion": 2, "clientCapabilities": {} },
        }));
        assert_eq!(response["id"], json!(7));
        assert_eq!(
            response["result"]["agentCapabilities"]["loadSession"],
            json!(true)
        );
        assert_eq!(
            response["result"]["agentCapabilities"]["promptCapabilities"]["image"],
            json!(true),
            "T3 refuses to attach an image unless the agent advertises this"
        );
        assert!(response["result"]["agentCapabilities"]["sessionCapabilities"]["list"].is_object());
        assert!(
            response["result"]["agentCapabilities"]["sessionCapabilities"]["close"].is_object(),
            "T3 only closes a session on teardown when the agent advertises it"
        );
        assert_eq!(
            response["result"]["agentInfo"]["name"],
            json!("rig deepwriter")
        );
        // The editor asked for v2; the proxy answers v1 and says so through the
        // capability set rather than by echoing a version it cannot serve.
        assert_eq!(response["result"]["protocolVersion"], json!(1));
    }

    #[test]
    fn session_new_carries_the_agent_in_meta() {
        let mut relay = relay(None);
        let outbound = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": { "cwd": "/home/dev/project", "mcpServers": [] },
            }))
            .expect("forwarded");
        assert_eq!(outbound["method"], json!("session/new"));
        assert_eq!(
            outbound["params"]["_meta"]["rig"]["agent"],
            json!("deepwriter")
        );
        assert_eq!(outbound["params"]["cwd"], json!("/home/dev/project"));
    }

    #[test]
    fn without_an_agent_the_runtime_offers_the_catalog() {
        // `rig acp` with no `--agent`: the runtime answers `session/new` with
        // its agents as the `model` option, and the editor's pick reaches it
        // untouched.
        let mut relay = Relay::new(RelayOptions {
            agent: None,
            session: None,
            workdir: None,
            sync: None,
            version: "1.2.3",
        });
        let new = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "session/new",
            "params": { "cwd": "/home/dev/project", "mcpServers": [] },
        });
        let outbound = relay.outbound(&new).expect("forwarded");
        assert_eq!(outbound, new, "no agent is invented");
        let pick = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/set_config_option",
            "params": { "sessionId": "s1", "configId": "model", "value": "echo · small" },
        });
        assert_eq!(relay.outbound(&pick).expect("forwarded"), pick);
        let initialize =
            relay.initialize_response(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize"}));
        assert_eq!(initialize["result"]["agentInfo"]["name"], json!("rig"));
        assert_eq!(initialize["result"]["agentInfo"]["title"], json!("rig"));
    }

    #[test]
    fn session_new_keeps_other_rig_meta_fields() {
        let mut relay = relay(None);
        let outbound = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": {
                    "cwd": "/home/dev/project",
                    "mcpServers": [],
                    "_meta": { "rig": { "workdir": { "kind": "persistent", "name": "p" } } },
                },
            }))
            .expect("forwarded");
        assert_eq!(
            outbound["params"]["_meta"]["rig"]["agent"],
            json!("deepwriter")
        );
        assert_eq!(
            outbound["params"]["_meta"]["rig"]["workdir"]["name"],
            json!("p")
        );
    }

    #[test]
    fn a_configured_workdir_is_carried_in_meta() {
        let mut relay = Relay::new(RelayOptions {
            agent: Some("deepwriter"),
            session: None,
            workdir: Some(json!({ "kind": "persistent", "name": "editor" })),
            sync: None,
            version: "1.2.3",
        });
        let outbound = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": { "cwd": "/home/dev/project", "mcpServers": [] },
            }))
            .expect("forwarded");
        assert_eq!(
            outbound["params"]["_meta"]["rig"]["workdir"]["name"],
            json!("editor")
        );
        assert_eq!(
            outbound["params"]["_meta"]["rig"]["agent"],
            json!("deepwriter")
        );

        // What the editor sent wins.
        let outbound = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/new",
                "params": {
                    "cwd": "/home/dev/project",
                    "mcpServers": [],
                    "_meta": { "rig": { "workdir": { "kind": "persistent", "name": "mine" } } },
                },
            }))
            .expect("forwarded");
        assert_eq!(
            outbound["params"]["_meta"]["rig"]["workdir"]["name"],
            json!("mine")
        );
    }

    #[test]
    fn other_methods_and_notifications_pass_through() {
        let mut relay = relay(None);
        let prompt = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/prompt",
            "params": { "sessionId": "s1", "prompt": [{ "type": "text", "text": "hi" }] },
        });
        assert_eq!(relay.outbound(&prompt), Some(prompt));
        let notification = json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": {} });
        assert_eq!(relay.outbound(&notification), Some(notification));
    }

    #[test]
    fn runtime_requests_get_a_new_id_and_the_response_is_translated_back() {
        let mut relay = relay(None);
        let from_runtime = relay
            .inbound(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/request_permission",
                "params": { "sessionId": "s1" },
            }))
            .expect("forwarded");
        let relayed = from_runtime["id"].as_str().expect("relayed id").to_string();
        assert_ne!(
            relayed, "1",
            "an editor that also used id 1 must not collide"
        );

        let back = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": relayed,
                "result": { "outcome": { "outcome": "selected", "optionId": "allow" } },
            }))
            .expect("forwarded");
        assert_eq!(
            back["id"],
            json!(1),
            "the runtime gets its own id type back"
        );
    }

    #[test]
    fn notifications_from_the_runtime_are_untouched() {
        let mut relay = relay(None);
        let update = json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": "s1", "update": { "sessionUpdate": "agent_message_chunk" } },
        });
        assert_eq!(relay.inbound(update.clone()), Some(update));
    }

    #[test]
    fn a_pinned_session_new_is_answered_with_the_resolved_id() {
        let mut relay = relay(Some("review-mr-42"));
        let response = relay.pinned_new_response(
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "session/new",
                "params": { "cwd": "/home/dev/project", "mcpServers": [] },
            }),
            "s1",
        );
        assert_eq!(response["id"], json!(5));
        assert_eq!(response["result"]["sessionId"], json!("s1"));
        assert_eq!(response.get("method"), None);
        assert_eq!(relay.pinned_id.as_deref(), Some("s1"));
    }

    /// Drive the relay against a stub runtime over a real WebSocket and an
    /// in-memory stdio pair: the full editor path minus the editor.
    fn prompt_frame(blocks: Value) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "session/prompt",
            "params": { "sessionId": "s1", "prompt": blocks },
        })
    }

    #[test]
    fn base64_decodes_standard_input() {
        assert_eq!(decode_base64("aGk=").expect("decode"), b"hi");
        assert_eq!(
            decode_base64("aGVsbG8gd29ybGQ=").expect("decode"),
            b"hello world"
        );
        assert_eq!(decode_base64("").expect("empty"), Vec::<u8>::new());
        assert!(decode_base64("!!!!").is_none());
    }

    #[test]
    fn text_only_prompts_are_left_alone() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let client = RuntimeClient::new(RuntimeEndpoint {
            base_url: "http://127.0.0.1:1".to_string(),
            token: "t".to_string(),
            insecure_tls: false,
        })
        .expect("client");
        let mut frame = prompt_frame(json!([{ "type": "text", "text": "hello" }]));
        let before = frame.clone();
        runtime
            .block_on(prompt_blocks(&mut frame, &client))
            .expect("no rewrite");
        assert_eq!(frame, before);
    }

    #[test]
    fn resource_links_become_the_file_path() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let client = RuntimeClient::new(RuntimeEndpoint {
            base_url: "http://127.0.0.1:1".to_string(),
            token: "t".to_string(),
            insecure_tls: false,
        })
        .expect("client");
        let mut frame = prompt_frame(json!([
            { "type": "text", "text": "look at" },
            { "type": "resource_link", "uri": "file:///home/dev/project/src/main.rs", "name": "main.rs" },
        ]));
        runtime
            .block_on(prompt_blocks(&mut frame, &client))
            .expect("rewrite");
        let blocks = frame["params"]["prompt"].as_array().expect("array");
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            blocks[1],
            json!({ "type": "text", "text": "/home/dev/project/src/main.rs" })
        );
    }

    /// An image is uploaded and named by the path it landed on.
    #[test]
    fn images_are_uploaded_and_referenced_by_path() {
        use axum::{
            routing::{get, post},
            Router,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new()
                .route(
                    "/v1/sessions/s1",
                    get(|| async { axum::Json(json!({ "id": "s1", "status": "idle" })) }),
                )
                .route(
                    "/v1/sessions/s1/files",
                    post(|| async {
                        axum::Json(json!({
                            "sessionId": "s1",
                            "path": "/home/agent/uploads/images/shot.png",
                            "size": 3,
                        }))
                    }),
                );
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

            let client = RuntimeClient::new(RuntimeEndpoint {
                base_url: format!("http://{address}"),
                token: "t".to_string(),
                insecure_tls: false,
            })
            .expect("client");
            let mut frame = prompt_frame(json!([
                { "type": "image", "mimeType": "image/png", "data": "aGk=" },
            ]));
            prompt_blocks(&mut frame, &client).await.expect("rewrite");
            let blocks = frame["params"]["prompt"].as_array().expect("array");
            assert_eq!(
                blocks[0],
                json!({
                    "type": "text",
                    "text": "Image attached by the editor: /home/agent/uploads/images/shot.png",
                })
            );
            server.abort();
        });
    }

    /// `--session` names a session, and the runtime answers with ids. A name
    /// the runtime does not have must fail here, not at the first prompt.
    #[test]
    fn a_pinned_name_resolves_to_the_runtime_id_and_an_unknown_name_fails() {
        use axum::{routing::get, Router};

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new()
                .route(
                    "/v1/sessions/s1",
                    get(|| async { axum::Json(json!({ "id": "s1", "status": "stopped" })) }),
                )
                .route(
                    "/v1/sessions/by-name/review-mr-42",
                    get(|| async { axum::Json(json!({ "id": "s1", "status": "stopped" })) }),
                )
                .route(
                    "/v1/sessions/by-name/recycled",
                    get(|| async { axum::Json(json!({ "id": "s2", "status": "recycled" })) }),
                );
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

            let client = RuntimeClient::new(RuntimeEndpoint {
                base_url: format!("http://{address}"),
                token: "t".to_string(),
                insecure_tls: false,
            })
            .expect("client");

            assert_eq!(
                pinned_session(&client, "review-mr-42")
                    .await
                    .expect("name")
                    .0,
                "s1"
            );
            assert_eq!(pinned_session(&client, "s1").await.expect("id").0, "s1");

            let err = pinned_session(&client, "missing")
                .await
                .expect_err("an unknown name is an error");
            assert!(err.message.contains("missing"), "{}", err.message);

            let (id, fs) = pinned_session(&client, "recycled")
                .await
                .expect("a recycled session starts over on load");
            assert_eq!(id, "s2");
            assert!(fs.is_none(), "the old paths are gone");

            server.abort();
        });
    }

    #[test]
    fn relays_an_editor_session_through_the_runtime() {
        use tokio::io::{AsyncBufReadExt, BufReader};

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(stub_runtime(listener));

            let endpoint = RuntimeEndpoint {
                base_url: format!("http://{address}"),
                token: "t".to_string(),
                insecure_tls: false,
            };
            let (client_write, relay_input) = tokio::io::duplex(64 * 1024);
            let (relay_output, client_read) = tokio::io::duplex(64 * 1024);
            let options = RelayOptions {
                agent: Some("deepwriter"),
                session: None,
                workdir: None,
                sync: None,
                version: "9.9.9",
            };
            let relay = tokio::spawn(async move {
                if let Err(err) = run(&endpoint, options, relay_input, relay_output).await {
                    eprintln!("relay stopped: {err}");
                }
            });

            let mut output = BufReader::new(client_read).lines();
            let mut input = client_write;

            // initialize is answered by the proxy, not the runtime.
            let reply = exchange(
                &mut input,
                &mut output,
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": { "protocolVersion": 2, "clientCapabilities": {} },
                }),
            )
            .await;
            assert_eq!(reply["result"]["protocolVersion"], json!(1));
            assert_eq!(
                reply["result"]["agentInfo"]["name"],
                json!("rig deepwriter")
            );

            // session/new reaches the runtime with the agent attached.
            let reply = exchange(
                &mut input,
                &mut output,
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "session/new",
                    "params": { "cwd": "/home/dev/project", "mcpServers": [] },
                }),
            )
            .await;
            assert_eq!(reply["result"]["sessionId"], json!("s1"));

            // A prompt streams updates, asks for permission, and settles. The
            // answer is the last of those frames, not the first.
            send_frame(
                &mut input,
                json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "session/prompt",
                    "params": {
                        "sessionId": "s1",
                        "prompt": [{ "type": "text", "text": "hello" }],
                    },
                }),
            )
            .await;
            let mut saw_update = false;
            let mut saw_permission = false;
            let mut settled = false;
            for _ in 0..6 {
                let value = read_frame(&mut output).await;
                if value.get("method").is_none() {
                    assert_eq!(value["id"], json!(3), "{value}");
                    assert_eq!(value["result"]["stopReason"], json!("end_turn"));
                    settled = true;
                    break;
                }
                match value["method"].as_str() {
                    Some("session/update") => {
                        assert_eq!(
                            value["params"]["update"]["sessionUpdate"],
                            json!("agent_message_chunk")
                        );
                        saw_update = true;
                    }
                    Some("session/request_permission") => {
                        let relayed = value["id"].as_str().expect("relayed id").to_string();
                        assert_ne!(relayed, "1");
                        send_frame(
                            &mut input,
                            json!({
                                "jsonrpc": "2.0",
                                "id": relayed,
                                "result": {
                                    "outcome": { "outcome": "selected", "optionId": "allow" }
                                },
                            }),
                        )
                        .await;
                        saw_permission = true;
                    }
                    other => panic!("unexpected frame: {other:?} {value}"),
                }
            }
            assert!(saw_update, "the transcript streamed");
            assert!(saw_permission, "the permission request was relayed");
            assert!(settled, "the turn settled");

            drop(input);
            let _ = relay.await;
            server.abort();
        });
    }

    type ClientInput = tokio::io::DuplexStream;
    type ClientOutput = tokio::io::Lines<tokio::io::BufReader<tokio::io::DuplexStream>>;

    async fn send_frame(input: &mut ClientInput, frame: Value) {
        use tokio::io::AsyncWriteExt;
        input
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
        input.flush().await.unwrap();
    }

    async fn read_frame(output: &mut ClientOutput) -> Value {
        let line = tokio::time::timeout(std::time::Duration::from_secs(5), output.next_line())
            .await
            .expect("frame in time")
            .expect("line")
            .expect("utf8");
        serde_json::from_str(&line).expect("json")
    }

    /// Write one frame and read one back.
    async fn exchange(input: &mut ClientInput, output: &mut ClientOutput, frame: Value) -> Value {
        send_frame(input, frame).await;
        read_frame(output).await
    }

    /// The connection must not go silent: a proxy with a ~100 second idle
    /// timeout drops it, and the editor then sees a dead agent.
    #[test]
    fn the_proxy_pings_while_it_waits() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        // Shorter than any real timeout, so the test is quick.
        std::env::set_var("RIG_ACP_PING_MS", "50");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let pinged = Arc::new(AtomicBool::new(false));
            let seen = pinged.clone();

            use axum::{
                extract::ws::{Message as AxumMessage, WebSocketUpgrade},
                routing::get,
                Router,
            };
            let app = Router::new().route(
                "/v1/acp",
                get(|ws: WebSocketUpgrade| async move {
                    ws.on_upgrade(|mut socket| async move {
                        while let Some(Ok(message)) = socket.recv().await {
                            if matches!(message, AxumMessage::Ping(_)) {
                                seen.store(true, Ordering::SeqCst);
                            }
                        }
                    })
                }),
            );
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

            let endpoint = RuntimeEndpoint {
                base_url: format!("http://{address}"),
                token: "t".to_string(),
                insecure_tls: false,
            };
            // stdin stays open and silent, which is the editor's idle state.
            let (_stdin_keep, relay_input) = tokio::io::duplex(64);
            let (relay_output, _out) = tokio::io::duplex(64 * 1024);
            let options = RelayOptions {
                agent: Some("echo"),
                session: None,
                workdir: None,
                sync: None,
                version: "9.9.9",
            };
            let relay = tokio::spawn(async move {
                if let Err(err) = run(&endpoint, options, relay_input, relay_output).await {
                    eprintln!("relay stopped: {err}");
                }
            });

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < deadline && !pinged.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            assert!(
                pinged.load(Ordering::SeqCst),
                "an idle connection must send pings, or a proxy will cut it"
            );
            relay.abort();
            server.abort();
        });
        std::env::remove_var("RIG_ACP_PING_MS");
    }

    /// A stub runtime that speaks just enough ACP for the relay test.
    async fn stub_runtime(listener: tokio::net::TcpListener) {
        use axum::{
            extract::ws::{Message as AxumMessage, WebSocketUpgrade},
            routing::get,
            Router,
        };
        let app = Router::new().route(
            "/v1/acp",
            get(|headers: axum::http::HeaderMap, ws: WebSocketUpgrade| async move {
                // `/v1/acp` takes the administrative token as a header, not as a
                // query parameter. A query-only client gets 401 here.
                assert_eq!(
                    headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok()),
                    Some("Bearer t"),
                    "the upgrade must carry the token as a header"
                );
                ws.on_upgrade(|mut socket| async move {
                    loop {
                        let Some(Ok(message)) = socket.recv().await else { return };
                        let AxumMessage::Text(text) = message else { continue };
                        let frame: Value = serde_json::from_str(&text).expect("json");
                        let id = frame["id"].clone();
                        match frame["method"].as_str() {
                            Some("initialize") => {
                                socket
                                    .send(AxumMessage::Text(
                                        json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": { "protocolVersion": 1, "agentCapabilities": {} },
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await
                                    .unwrap();
                            }
                            Some("session/new") => {
                                assert_eq!(
                                    frame["params"]["_meta"]["rig"]["agent"],
                                    json!("deepwriter")
                                );
                                assert_eq!(frame["params"]["cwd"], json!("/home/dev/project"));
                                socket
                                    .send(AxumMessage::Text(
                                        json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": { "sessionId": "s1" },
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await
                                    .unwrap();
                            }
                            Some("session/prompt") => {
                                socket
                                    .send(AxumMessage::Text(
                                        json!({
                                            "jsonrpc": "2.0",
                                            "method": "session/update",
                                            "params": {
                                                "sessionId": "s1",
                                                "update": {
                                                    "sessionUpdate": "agent_message_chunk",
                                                    "content": { "type": "text", "text": "hi" },
                                                },
                                            },
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await
                                    .unwrap();
                                socket
                                    .send(AxumMessage::Text(
                                        json!({
                                            "jsonrpc": "2.0",
                                            "id": 1,
                                            "method": "session/request_permission",
                                            "params": { "sessionId": "s1", "options": [] },
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await
                                    .unwrap();
                                // The answer comes back with the runtime's own id.
                                loop {
                                    let Some(Ok(message)) = socket.recv().await else {
                                        return;
                                    };
                                    let AxumMessage::Text(reply) = message else {
                                        // A keepalive ping is not a reply.
                                        continue;
                                    };
                                    let reply: Value = serde_json::from_str(&reply).expect("json");
                                    if reply.get("method").is_none() {
                                        assert_eq!(reply["id"], json!(1), "{reply}");
                                        assert_eq!(
                                            reply["result"]["outcome"]["optionId"],
                                            json!("allow")
                                        );
                                        break;
                                    }
                                }
                                socket
                                    .send(AxumMessage::Text(
                                        json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": { "stopReason": "end_turn" },
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await
                                    .unwrap();
                            }
                            _ => {}
                        }
                    }
                })
            }),
        );
        axum::serve(listener, app).await.unwrap();
    }

    #[test]
    fn the_pinned_replay_is_an_internal_request_whose_answer_is_swallowed() {
        let mut relay = relay(Some("review-mr-42"));
        let request = relay.pinned_replay_request("s1");
        assert_eq!(request["method"], json!("session/load"));
        assert_eq!(request["params"]["sessionId"], json!("s1"));
        let id = request["id"].as_str().expect("id").to_string();
        assert!(
            relay.answers_internal_request(&json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
            "the editor never asked for this"
        );
        assert!(
            !relay
                .answers_internal_request(&json!({ "jsonrpc": "2.0", "id": "else", "result": {} })),
            "an answer the editor is waiting for stays"
        );
    }

    #[test]
    fn a_pinned_replay_answer_carries_the_paths_a_scoped_token_cannot_read() {
        let mut relay = relay(Some("review-mr-42"));
        relay.pending_pinned_sync = Some(("s1".to_string(), "/home/dev/project".to_string()));
        let request = relay.pinned_replay_request("s1");
        let id = request["id"].as_str().expect("id").to_string();
        let answer = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "_meta": { "rig": {
                    "homeDir": "/data/sessions/s1/home",
                    "workdirHostPath": "/data/sessions/s1/workdir",
                    "guestWorkdir": "/home/dev/project",
                } },
            },
        });
        assert!(relay.answers_internal_request(&answer));
        let (session, cwd, fs) = relay.pinned_sync_from(&answer).expect("paths");
        assert_eq!(session, "s1");
        assert_eq!(cwd, "/home/dev/project");
        assert_eq!(fs.workdir_host_path, "/data/sessions/s1/workdir");
        assert_eq!(fs.guest_workdir.as_deref(), Some("/home/dev/project"));
        assert!(relay.pinned_sync_from(&answer).is_none(), "taken once");
    }

    #[test]
    fn a_new_session_answer_carries_the_runtime_paths() {
        let mut relay = relay(None);
        let request = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": { "cwd": "/home/dev/project", "mcpServers": [] },
        });
        let forwarded = relay.outbound(&request).expect("forwarded");
        relay.note_new_session(&request, &forwarded);
        let answer = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {
                "sessionId": "s1",
                "_meta": { "rig": {
                    "homeDir": "/data/sessions/s1/home",
                    "workdirHostPath": "/data/sessions/s1/workdir",
                } },
            },
        });
        let (session, cwd, fs) = relay.take_new_session(&answer).expect("created");
        assert_eq!(session, "s1");
        assert_eq!(cwd, "/home/dev/project");
        assert_eq!(
            fs.expect("paths").workdir_host_path,
            "/data/sessions/s1/workdir"
        );
    }

    #[test]
    fn two_creations_in_flight_each_keep_their_own_cwd() {
        let mut relay = relay(None);
        for (id, cwd) in [(1, "/home/dev/one"), (2, "/home/dev/two")] {
            let request = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "session/new",
                "params": { "cwd": cwd, "mcpServers": [] },
            });
            let forwarded = relay.outbound(&request).expect("forwarded");
            relay.note_new_session(&request, &forwarded);
        }
        // The second answer arrives first, which used to overwrite the first.
        let (second, cwd, _) = relay
            .take_new_session(&json!({
                "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "s2" },
            }))
            .expect("second");
        assert_eq!((second.as_str(), cwd.as_str()), ("s2", "/home/dev/two"));
        let (first, cwd, _) = relay
            .take_new_session(&json!({
                "jsonrpc": "2.0", "id": 1, "result": { "sessionId": "s1" },
            }))
            .expect("first");
        assert_eq!((first.as_str(), cwd.as_str()), ("s1", "/home/dev/one"));
    }

    #[test]
    fn a_created_session_reports_its_paths_after_the_answer() {
        // `session/new` answers before the create runs, so the paths arrive as a
        // notification; sync needs the editor's cwd, which the relay kept.
        let frame = json!({
            "jsonrpc": "2.0",
            "method": "_rig/session_fs",
            "params": {
                "sessionId": "s1",
                "homeDir": "/data/sessions/s1/home",
                "workdirHostPath": "/data/sessions/s1/workdir",
                "guestWorkdir": "/home/dev/project",
            },
        });
        let (session, fs) = session_fs_update(&frame).expect("paths");
        assert_eq!(session, "s1");
        assert_eq!(fs.workdir_host_path, "/data/sessions/s1/workdir");
        assert_eq!(fs.guest_workdir.as_deref(), Some("/home/dev/project"));
        assert!(session_fs_update(&json!({ "method": "session/update", "params": {} })).is_none());
    }

    #[test]
    fn a_remote_session_defaults_to_a_persistent_workdir() {
        let mut relay = remote_relay(None);
        let outbound = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": { "cwd": "/home/dev/My Project", "mcpServers": [] },
            }))
            .expect("forwarded");
        let workdir = &outbound["params"]["_meta"]["rig"]["workdir"];
        assert_eq!(workdir["kind"], json!("persistent"));
        let name = workdir["name"].as_str().expect("name");
        assert_eq!(name, project_workdir_name("/home/dev/My Project"));
        assert!(!name.contains('/') && name != "." && name != "..");

        // The same project keeps its directory; another project does not.
        let again = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/new",
                "params": { "cwd": "/home/dev/My Project/", "mcpServers": [] },
            }))
            .expect("forwarded");
        assert_eq!(
            again["params"]["_meta"]["rig"]["workdir"]["name"],
            json!(name)
        );
        let other = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/new",
                "params": { "cwd": "/home/other/My Project", "mcpServers": [] },
            }))
            .expect("forwarded");
        assert_ne!(
            other["params"]["_meta"]["rig"]["workdir"]["name"],
            json!(name)
        );

        // What the editor chose still wins over the default.
        let chosen = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "session/new",
                "params": {
                    "cwd": "/home/dev/My Project",
                    "mcpServers": [],
                    "_meta": { "rig": { "workdir": { "kind": "persistent", "name": "mine" } } },
                },
            }))
            .expect("forwarded");
        assert_eq!(
            chosen["params"]["_meta"]["rig"]["workdir"]["name"],
            json!("mine")
        );
    }

    #[test]
    fn a_local_session_binds_the_editor_path_without_a_workdir_override() {
        // `sync == None` is the local runtime: the editor's path is the bind.
        let mut relay = relay(None);
        let outbound = relay
            .outbound(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": { "cwd": "/home/dev/project", "mcpServers": [] },
            }))
            .expect("forwarded");
        assert_eq!(
            outbound["params"]["_meta"]["rig"].get("workdir"),
            None,
            "a local runtime needs no workdir override"
        );
    }

    #[test]
    fn a_project_workdir_name_is_one_safe_stable_segment() {
        assert_eq!(
            project_workdir_name("/home/dev/project"),
            project_workdir_name("/home/dev/project")
        );
        assert_ne!(
            project_workdir_name("/home/dev/project"),
            project_workdir_name("/srv/project")
        );
        for path in [
            "/",
            "/home/dev/",
            "/home/dev/..",
            "/home/dev/My Project (v2)",
        ] {
            let name = project_workdir_name(path);
            assert!(!name.is_empty(), "{path}");
            assert!(
                !name.contains('/') && !name.contains('\\'),
                "{path}: {name}"
            );
            assert!(name != "." && name != "..", "{path}: {name}");
            assert!(name.starts_with("t3-"), "{path}: {name}");
        }
    }

    #[derive(Default)]
    struct RecordingSync {
        started: std::sync::Mutex<Vec<(String, String, String)>>,
    }

    impl crate::sync::SyncControl for RecordingSync {
        fn session_started(&self, session: &str, local: &str, remote: &str) {
            self.started.lock().unwrap().push((
                session.to_string(),
                local.to_string(),
                remote.to_string(),
            ));
        }
        fn stopped(&self) {}
    }

    #[test]
    fn an_absent_guest_workdir_keeps_syncing_and_a_different_one_does_not() {
        let sparse = json!({
            "homeDir": "/data/sessions/s1/home",
            "workdirHostPath": "/data/sessions/s1/workdir",
        });
        let fs = rig_fs_from(Some(&json!({ "_meta": { "rig": sparse } }))).expect("paths");
        assert_eq!(fs.guest_workdir, None);

        let recorder = std::sync::Arc::new(RecordingSync::default());
        let sync: Option<std::sync::Arc<dyn crate::sync::SyncControl>> = Some(recorder.clone());
        start_sync_with(&sync, "s1", "/home/dev/project", &fs);
        assert_eq!(
            recorder.started.lock().unwrap().as_slice(),
            [(
                "s1".to_string(),
                "/home/dev/project".to_string(),
                "/data/sessions/s1/workdir".to_string()
            )]
        );

        let elsewhere: SessionFsView = serde_json::from_value(json!({
            "homeDir": "/data/sessions/s2/home",
            "workdirHostPath": "/data/sessions/s2/workdir",
            "guestWorkdir": "/srv/other",
        }))
        .unwrap();
        // The mismatched path is skipped with the not-syncing line: nothing
        // reaches the sync engine.
        let before = recorder.started.lock().unwrap().len();
        start_sync_with(&sync, "s2", "/home/dev/project", &elsewhere);
        assert_eq!(recorder.started.lock().unwrap().len(), before);
    }

    #[test]
    fn a_nine_field_session_fs_parses_every_field_as_sent() {
        let fs: SessionFsView = serde_json::from_value(json!({
            "homeDir": "/data/sessions/s1/home",
            "workdirHostPath": "/data/sessions/s1/workdir",
            "guestWorkdir": "/home/dev/project",
            "rootStorePath": "/nix/store/does-not-exist",
            "nixUpper": "/data/sessions/s1/nix/upper",
            "nixWork": "/data/sessions/s1/nix/work",
            "nixState": "/data/sessions/s1/nix/state",
            "nixBin": "/nix/store/nix/bin",
            "materializePath": "/data/sessions/s1/materialize",
        }))
        .unwrap();
        assert_eq!(fs.home_dir, "/data/sessions/s1/home");
        assert_eq!(fs.workdir_host_path, "/data/sessions/s1/workdir");
        assert_eq!(fs.guest_workdir.as_deref(), Some("/home/dev/project"));
        assert_eq!(fs.root_store_path, "/nix/store/does-not-exist");
        assert_eq!(fs.nix_upper.as_deref(), Some("/data/sessions/s1/nix/upper"));
        assert_eq!(fs.nix_work.as_deref(), Some("/data/sessions/s1/nix/work"));
        assert_eq!(fs.nix_state.as_deref(), Some("/data/sessions/s1/nix/state"));
        assert_eq!(fs.nix_bin.as_deref(), Some("/nix/store/nix/bin"));
        assert_eq!(
            fs.materialize_path.as_deref(),
            Some("/data/sessions/s1/materialize")
        );
    }
}

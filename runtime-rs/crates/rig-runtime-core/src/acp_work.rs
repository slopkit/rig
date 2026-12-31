//! Outbound ACP client over a child process's stdin/stdout.
//!
//! Ported from `runtime/src/acp-work.ts`. Newline-delimited JSON-RPC: the
//! runtime is the *client* (it drives an ACP agent service like OpenCode), does
//! the `initialize` + `session/new` handshake, forwards `session/update`
//! notifications to the turn, and auto-answers `session/request_permission`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rig_core::core::error::RigError;
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::lines::next_line;
use crate::log::runtime_log;
use crate::version::runtime_version;

pub const DEFAULT_HANDSHAKE_TIMEOUT_MS: u64 = 30_000;

/// What each MCP server adds to the limit of `session/new` and `session/load`.
/// OpenCode answers them only after it has started the servers, one after the
/// other, and gives up on a hung one after about 37 seconds.
const MCP_SERVER_START_MS: u64 = 45_000;

pub type UpdateCallback = Arc<dyn Fn(&Value) + Send + Sync>;

#[derive(Debug, Clone, Default)]
pub struct AcpWorkResult {
    pub code: i32,
    pub stop_reason: String,
    pub output: String,
    pub updates: Vec<Value>,
    pub streamed_updates: bool,
}

impl AcpWorkResult {
    /// A turn that did not complete: `stop_reason` `error`, exit `code` 1, plus
    /// what the harness said and the updates collected so far.
    ///
    /// The pair is one contract with two readers: `stop_reason` `error` is what
    /// `complete_session_turn` records as a failed turn (and what marks the
    /// analytics turn failed), while `code` is what `fill_empty_error_output`
    /// names when the harness printed nothing and what the turn log reports. They
    /// are written once here instead of at each failure in `prompt`.
    fn failed(output: impl Into<String>, updates: Vec<Value>, streamed_updates: bool) -> Self {
        Self {
            code: 1,
            stop_reason: "error".into(),
            output: output.into(),
            updates,
            streamed_updates,
        }
    }
}

pub fn select_permission_option(options: &[Value]) -> Option<Value> {
    let find = |kind: &str| {
        options
            .iter()
            .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))
            .cloned()
    };
    find("allow_once")
        .or_else(|| find("allow_always"))
        .or_else(|| find("reject_once"))
        .or_else(|| find("reject_always"))
}

/// One model a harness offers.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessModel {
    pub id: String,
    pub name: String,
}

/// The models a harness offers for its ACP session, as it reported them.
///
/// A harness that answers `session/new` with a `model` select in
/// `configOptions` switches with `session/set_config_option` on that option;
/// one that answers with `models` (`SessionModelState`) switches with
/// `session/set_model`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessModels {
    /// The model select's option id; `None` means `session/set_model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_id: Option<String>,
    /// The model the harness started with, which a bare agent pick goes back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<String>,
    pub models: Vec<HarnessModel>,
}

impl HarnessModels {
    /// Read the models from a `session/new`, `session/load` or
    /// `session/set_config_option` result, or a `config_option_update`.
    ///
    /// The `model` select wins over `SessionModelState`, which is the order
    /// ACP clients read them in. `None` when the harness reports neither.
    pub fn from_result(result: &Value) -> Option<Self> {
        if let Some(options) = result.get("configOptions").and_then(Value::as_array) {
            let select = options.iter().find(|option| {
                option.get("category").and_then(Value::as_str) == Some("model")
                    && option.get("type").and_then(Value::as_str) == Some("select")
            });
            if let Some(select) = select {
                let mut models = Vec::new();
                flatten_select_options(select.get("options"), &mut models);
                return Some(Self {
                    config_id: select.get("id").and_then(Value::as_str).map(str::to_string),
                    initial: select
                        .get("currentValue")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string),
                    models,
                });
            }
        }
        let state = result.get("models")?;
        let models = state
            .get("availableModels")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(|model| {
                let id = model.get("modelId").and_then(Value::as_str)?;
                let name = model.get("name").and_then(Value::as_str).unwrap_or(id);
                Some(HarnessModel {
                    id: id.to_string(),
                    name: name.to_string(),
                })
            })
            .collect();
        Some(Self {
            config_id: None,
            initial: state
                .get("currentModelId")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            models,
        })
    }
}

/// A select's options, flat or grouped (`{ group, name, options }`).
fn flatten_select_options(options: Option<&Value>, out: &mut Vec<HarnessModel>) {
    for option in options.and_then(Value::as_array).into_iter().flatten() {
        if let Some(value) = option.get("value").and_then(Value::as_str) {
            let name = option.get("name").and_then(Value::as_str).unwrap_or(value);
            out.push(HarnessModel {
                id: value.to_string(),
                name: name.to_string(),
            });
        } else if option.get("options").is_some() {
            flatten_select_options(option.get("options"), out);
        }
    }
}

/// The harness sent nothing for as long as it may.
struct Silent;

struct UpdateSlot {
    updates: Vec<Value>,
    on_update: Option<UpdateCallback>,
}

/// Replace the models the session knows while keeping the one the harness
/// started with: a bare agent pick goes back to it after a switch.
fn update_models(inner: &Inner, fresh: HarnessModels) {
    let mut slot = inner.models.lock().expect("acp models");
    let initial = slot.as_ref().and_then(|known| known.initial.clone());
    *slot = Some(HarnessModels { initial, ..fresh });
}

struct Inner {
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    /// Requests waiting for a reply. `None` once the harness's stdout has
    /// ended: no reply can come any more.
    pending: Mutex<Option<HashMap<u64, oneshot::Sender<Value>>>>,
    updates: Mutex<Option<UpdateSlot>>,
    permission_ids: Mutex<HashSet<u64>>,
    session_id: Mutex<String>,
    /// What the harness said it offers, refreshed by its
    /// `config_option_update` notifications.
    models: Mutex<Option<HarnessModels>>,
    /// When the harness last sent anything.
    heard: Mutex<Instant>,
    next_id: AtomicU64,
    closed: AtomicBool,
}

#[derive(Clone)]
pub struct AcpWorkClient {
    inner: Arc<Inner>,
}

impl AcpWorkClient {
    pub fn session_id(&self) -> String {
        self.inner
            .session_id
            .lock()
            .expect("acp session id")
            .clone()
    }

    /// The models the harness reported for this session, if any.
    pub fn models(&self) -> Option<HarnessModels> {
        self.inner.models.lock().expect("acp models").clone()
    }

    /// Switch the harness's model: `session/set_config_option` on its model
    /// select, else `session/set_model`. An answer with an error fails, in the
    /// harness's own words.
    pub async fn set_model(&self, model: &str, timeout_ms: u64) -> Result<(), RigError> {
        let Some(models) = self.models() else {
            return Err(RigError::new(
                "the harness reports no models to choose from",
            ));
        };
        let session_id = self.session_id();
        let (method, params) = match &models.config_id {
            Some(config_id) => (
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": config_id, "value": model}),
            ),
            None => (
                "session/set_model",
                json!({"sessionId": session_id, "modelId": model}),
            ),
        };
        let (_id, rx) = self.request(method, params).await;
        let answer = AcpWorkClient::await_response(rx, timeout_ms).await?;
        if let Some(error) = answer.get("error") {
            return Err(RigError::new(format!(
                "the harness refused model {model}: {}",
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason given")
            )));
        }
        // A set_config_option answer carries the full option set again.
        if let Some(fresh) = HarnessModels::from_result(&answer["result"]) {
            update_models(&self.inner, fresh);
        }
        runtime_log(format!("ACP harness model set to {model} via {method}"));
        Ok(())
    }

    pub fn close(&self) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let inner = self.inner.clone();
        tokio::spawn(async move {
            if let Some(mut stdin) = inner.stdin.lock().await.take() {
                let _ = stdin.shutdown().await;
            }
        });
    }

    /// Ask the harness to stop the active turn (`session/cancel`). Fire and
    /// forget: the runtime drops the waiting prompt future separately, so this
    /// only tells the agent to stop working. A no-op after `close`.
    pub fn cancel(&self) {
        if self.inner.closed.load(Ordering::SeqCst) {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            let session_id = this.session_id();
            this.write_line(&json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": {"sessionId": session_id}
            }))
            .await;
        });
    }

    async fn write_line(&self, message: &Value) {
        if self.inner.closed.load(Ordering::SeqCst) {
            return;
        }
        let mut guard = self.inner.stdin.lock().await;
        if let Some(stdin) = guard.as_mut() {
            let mut line = serde_json::to_vec(message).unwrap_or_default();
            line.push(b'\n');
            let _ = stdin.write_all(&line).await;
            let _ = stdin.flush().await;
        }
    }

    /// The reply to request `id`. Fails at once when the harness is gone.
    fn expect_reply(&self, id: u64) -> oneshot::Receiver<Value> {
        let (tx, rx) = oneshot::channel();
        if let Some(pending) = self.inner.pending.lock().expect("acp pending").as_mut() {
            pending.insert(id, tx);
        }
        rx
    }

    async fn request(&self, method: &str, params: Value) -> (u64, oneshot::Receiver<Value>) {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let rx = self.expect_reply(id);
        self.write_line(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        (id, rx)
    }

    async fn await_response(
        rx: oneshot::Receiver<Value>,
        timeout_ms: u64,
    ) -> Result<Value, RigError> {
        match tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(_)) => Err(RigError::new("ACP request cancelled")),
            Err(_) => Err(RigError::new("ACP request timeout")),
        }
    }

    /// Ask the harness to resume a conversation it created earlier. `Ok(Some)`
    /// is the session id now in effect (`result.sessionId` when the harness
    /// answers with one, else the id we asked for); `Ok(None)` means only the
    /// caller's fallback can still proceed.
    async fn load_session(
        &self,
        previous: &str,
        guest_workdir: &str,
        mcp_servers: &[Value],
        timeout: u64,
    ) -> Result<Option<(String, Value)>, RigError> {
        let (_id, rx) = self
            .request(
                "session/load",
                json!({"sessionId": previous, "cwd": guest_workdir, "mcpServers": mcp_servers}),
            )
            .await;
        let loaded = AcpWorkClient::await_response(rx, timeout).await?;
        if loaded.get("error").is_some() {
            return Ok(None);
        }
        let id = loaded["result"]["sessionId"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| previous.to_string());
        runtime_log(format!("ACP session/load resumed {id}"));
        Ok(Some((id, loaded["result"].clone())))
    }

    /// Send a prompt and collect updates until the agent ends the turn.
    ///
    /// `idle_ms` is how long the harness may stay silent before the turn is
    /// cancelled. A turn that keeps sending has no limit here: whoever started
    /// it cancels it.
    pub async fn prompt(
        &self,
        message: &str,
        on_update: Option<UpdateCallback>,
        idle_ms: Option<u64>,
    ) -> AcpWorkResult {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        // `streamed_updates` may only be true if a callback actually consumes
        // the updates live; otherwise the caller must record them at turn end.
        let streamed = on_update.is_some();
        let on_breakdown = on_update.clone();
        *self.inner.updates.lock().expect("acp updates") = Some(UpdateSlot {
            updates: Vec::new(),
            on_update,
        });
        let rx = self.expect_reply(id);
        let session_id = self.session_id();
        *self.inner.heard.lock().expect("acp heard") = Instant::now();
        self.write_line(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {"sessionId": session_id, "prompt": [{"type": "text", "text": message}]}
        }))
        .await;

        let response = match idle_ms {
            None => rx.await.ok(),
            Some(idle_ms) => match self.reply_unless_silent(rx, idle_ms).await {
                Ok(value) => value,
                Err(Silent) => {
                    let permissions: Vec<u64> = self
                        .inner
                        .permission_ids
                        .lock()
                        .expect("acp permissions")
                        .iter()
                        .copied()
                        .collect();
                    for permission_id in permissions {
                        self.write_line(&json!({"jsonrpc": "2.0", "id": permission_id, "result": {"outcome": {"outcome": "cancelled"}}})).await;
                    }
                    self.write_line(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session_id}})).await;
                    let updates = self.take_updates();
                    return AcpWorkResult::failed(
                        format!(
                            "the harness stalled: no message for {idle_ms}ms after {} update(s)",
                            updates.len()
                        ),
                        updates,
                        streamed,
                    );
                }
            },
        };

        let mut updates = self.take_updates();
        if let Some(pending) = self.inner.pending.lock().expect("acp pending").as_mut() {
            pending.remove(&id);
        }
        self.inner
            .permission_ids
            .lock()
            .expect("acp permissions")
            .clear();

        let Some(response) = response else {
            return AcpWorkResult::failed("ACP peer closed", updates, streamed);
        };
        // Before the checks below: a refused or cut-off turn spent its tokens.
        if let Some(update) = usage_breakdown_update(&response["result"]["usage"], &updates) {
            if let Some(callback) = on_breakdown {
                callback(&update);
            }
            updates.push(update);
        }
        if response.get("error").is_some() {
            return AcpWorkResult::failed(
                response["error"]["message"]
                    .as_str()
                    .unwrap_or("ACP prompt failed"),
                updates,
                streamed,
            );
        }
        if response["result"]["stopReason"].as_str() != Some("end_turn") {
            return AcpWorkResult::failed(String::new(), updates, streamed);
        }
        AcpWorkResult {
            code: 0,
            stop_reason: "end_turn".into(),
            output: collect_message_text(&updates),
            updates,
            streamed_updates: streamed,
        }
    }

    /// The reply to a prompt, `None` when the harness is gone, or [`Silent`]
    /// once it has sent nothing at all for `idle_ms`.
    async fn reply_unless_silent(
        &self,
        mut rx: oneshot::Receiver<Value>,
        idle_ms: u64,
    ) -> Result<Option<Value>, Silent> {
        let idle = Duration::from_millis(idle_ms);
        loop {
            let deadline = *self.inner.heard.lock().expect("acp heard") + idle;
            if let Ok(reply) = tokio::time::timeout_at(deadline, &mut rx).await {
                return Ok(reply.ok());
            }
            if *self.inner.heard.lock().expect("acp heard") + idle <= Instant::now() {
                return Err(Silent);
            }
        }
    }

    fn take_updates(&self) -> Vec<Value> {
        self.inner
            .updates
            .lock()
            .expect("acp updates")
            .take()
            .map(|slot| slot.updates)
            .unwrap_or_default()
    }
}

/// Handshake with an ACP agent service and return a client.
///
/// `resume` is the ACP session id a previous harness process for this session
/// created. When the harness advertises `loadSession`, the runtime asks it to
/// `session/load` that conversation instead of starting a new one, so a
/// restarted harness (deploy, crash, resume) continues the agent's context
/// rather than silently beginning a new conversation. A harness without the
/// capability, or a load the harness refuses, falls back to `session/new`.
///
/// `mcp_servers` goes with both calls ([`crate::session_mcp::acp_mcp_servers`]):
/// a harness keeps no server of a conversation it loads.
pub async fn connect_acp_work(
    stdin: ChildStdin,
    stdout: ChildStdout,
    handshake_timeout_ms: Option<u64>,
    guest_workdir: &str,
    mcp_servers: &[Value],
    resume: Option<&str>,
) -> Result<AcpWorkClient, RigError> {
    let inner = Arc::new(Inner {
        stdin: tokio::sync::Mutex::new(Some(stdin)),
        pending: Mutex::new(Some(HashMap::new())),
        updates: Mutex::new(None),
        permission_ids: Mutex::new(HashSet::new()),
        session_id: Mutex::new(String::new()),
        models: Mutex::new(None),
        heard: Mutex::new(Instant::now()),
        next_id: AtomicU64::new(1),
        closed: AtomicBool::new(false),
    });
    let client = AcpWorkClient {
        inner: inner.clone(),
    };
    spawn_reader(inner, stdout);

    let timeout = handshake_timeout_ms.unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT_MS);
    let (_id, rx) = client
        .request(
            "initialize",
            json!({"protocolVersion": 1, "clientInfo": {"name": "rig-runtime", "version": runtime_version()}}),
        )
        .await;
    let initialize = match AcpWorkClient::await_response(rx, timeout).await {
        Ok(value) => value,
        Err(err) => {
            client.close();
            return Err(err);
        }
    };
    if initialize.get("error").is_some()
        || initialize["result"]["protocolVersion"].as_i64() != Some(1)
    {
        client.close();
        return Err(RigError::new(
            initialize["error"]["message"]
                .as_str()
                .unwrap_or("ACP initialize failed"),
        ));
    }

    let timeout = timeout + MCP_SERVER_START_MS * mcp_servers.len() as u64;
    let can_load = initialize["result"]["agentCapabilities"]["loadSession"]
        .as_bool()
        .unwrap_or(false);
    let resumed = match resume.map(str::trim).filter(|id| !id.is_empty()) {
        Some(previous) if can_load => client
            .load_session(previous, guest_workdir, mcp_servers, timeout)
            .await
            .unwrap_or_else(|err| {
                runtime_log(format!(
                    "ACP session/load {previous} failed ({}); starting a new conversation",
                    err.message
                ));
                None
            }),
        Some(previous) => {
            runtime_log(format!(
                "ACP harness cannot load session {previous}; starting a new conversation"
            ));
            None
        }
        None => None,
    };
    if let Some((previous, result)) = resumed {
        *client.inner.session_id.lock().expect("acp session id") = previous;
        *client.inner.models.lock().expect("acp models") = HarnessModels::from_result(&result);
        return Ok(client);
    }

    let (_id, rx) = client
        .request(
            "session/new",
            json!({"cwd": guest_workdir, "mcpServers": mcp_servers}),
        )
        .await;
    let created = match AcpWorkClient::await_response(rx, timeout).await {
        Ok(value) => value,
        Err(err) => {
            client.close();
            return Err(err);
        }
    };
    let Some(created_session) = created["result"]["sessionId"].as_str() else {
        client.close();
        return Err(RigError::new(
            created["error"]["message"]
                .as_str()
                .unwrap_or("ACP session/new failed"),
        ));
    };
    *client.inner.session_id.lock().expect("acp session id") = created_session.to_string();
    *client.inner.models.lock().expect("acp models") =
        HarnessModels::from_result(&created["result"]);
    Ok(client)
}

/// Longest message a harness may send. It runs what the session's user wants,
/// so the runtime does not hold more of it than this.
const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

fn spawn_reader(inner: Arc<Inner>, stdout: ChildStdout) {
    tokio::spawn(async move {
        let mut stdout = BufReader::new(stdout);
        while let Ok(Some(line)) = next_line(&mut stdout, MAX_MESSAGE_BYTES).await {
            *inner.heard.lock().expect("acp heard") = Instant::now();
            if line.cut {
                runtime_log(format!(
                    "a harness sent a message over {MAX_MESSAGE_BYTES} bytes; dropped it"
                ));
                continue;
            }
            if let Ok(message) = serde_json::from_slice::<Value>(&line.bytes) {
                dispatch(&inner, message).await;
            }
        }
        inner.pending.lock().expect("acp pending").take();
    });
}

async fn dispatch(inner: &Arc<Inner>, message: Value) {
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_string);
    let id = message.get("id").and_then(Value::as_u64);
    if let Some(method) = method {
        if method == "session/update" {
            let update = message["params"]["update"].clone();
            if update.is_null() {
                return;
            }
            // The harness's own options describe the harness, not the rig
            // session: the client's `model` option is the runner's agents.
            // Keep the models current and leave the update out of the turn.
            if update.get("sessionUpdate").and_then(Value::as_str) == Some("config_option_update") {
                if let Some(fresh) = HarnessModels::from_result(&update) {
                    update_models(inner, fresh);
                }
                return;
            }
            // Collect the update and clone the callback under the lock, then
            // invoke outside it: the callback persists to the bridge and its
            // SQLite store, which must not block `take_updates`.
            let callback = if let Some(slot) = inner.updates.lock().expect("acp updates").as_mut() {
                slot.updates.push(update.clone());
                slot.on_update.clone()
            } else {
                None
            };
            if let Some(callback) = callback {
                callback(&update);
            }
            return;
        }
        if method == "session/request_permission" {
            if let Some(id) = id {
                let options = message["params"]["options"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let selected = select_permission_option(&options);
                let result = match selected.and_then(|option| option.get("optionId").cloned()) {
                    Some(option_id) => {
                        json!({"outcome": {"outcome": "selected", "optionId": option_id}})
                    }
                    None => json!({"outcome": {"outcome": "cancelled"}}),
                };
                inner
                    .permission_ids
                    .lock()
                    .expect("acp permissions")
                    .insert(id);
                write_raw(
                    inner,
                    &json!({"jsonrpc": "2.0", "id": id, "result": result}),
                )
                .await;
                inner
                    .permission_ids
                    .lock()
                    .expect("acp permissions")
                    .remove(&id);
            }
            return;
        }
        if let Some(id) = id {
            write_raw(
                inner,
                &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}}),
            )
            .await;
        }
        return;
    }
    if let Some(id) = id {
        let waiting = inner
            .pending
            .lock()
            .expect("acp pending")
            .as_mut()
            .and_then(|pending| pending.remove(&id));
        if let Some(tx) = waiting {
            let _ = tx.send(message);
        }
    }
}

async fn write_raw(inner: &Arc<Inner>, message: &Value) {
    let mut guard = inner.stdin.lock().await;
    if let Some(stdin) = guard.as_mut() {
        let mut line = serde_json::to_vec(message).unwrap_or_default();
        line.push(b'\n');
        let _ = stdin.write_all(&line).await;
        let _ = stdin.flush().await;
    }
}

/// The turn's token breakdown as a `usage_update`, with the harness's own
/// `usage` object (from its `session/prompt` answer) under `_meta.usage`.
///
/// It repeats the turn's last `usage_update`, so a client that reads only the
/// context meter sees the same numbers twice. A harness that sent none gets
/// `used` from the breakdown and a `size` of 0: the window is unknown.
///
/// A turn that asked no model has none: claude-agent-acp answers `/context`
/// with counts that are all 0, and an update would reset the client's meter.
fn usage_breakdown_update(usage: &Value, updates: &[Value]) -> Option<Value> {
    let fields = usage.as_object()?;
    if !fields.values().any(|count| count.as_f64() > Some(0.0)) {
        return None;
    }
    let mut update = updates
        .iter()
        .rfind(|update| update["sessionUpdate"] == "usage_update")
        .cloned()
        .unwrap_or_else(|| {
            let used = fields.get("totalTokens").and_then(Value::as_u64);
            json!({"sessionUpdate": "usage_update", "used": used.unwrap_or(0), "size": 0})
        });
    if !update["_meta"].is_object() {
        update["_meta"] = json!({});
    }
    update["_meta"]["usage"] = usage.clone();
    Some(update)
}

fn collect_message_text(updates: &[Value]) -> String {
    updates
        .iter()
        .filter(|update| {
            update.get("sessionUpdate").and_then(Value::as_str) == Some("agent_message_chunk")
        })
        .filter_map(|update| {
            update
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
        })
        .collect::<Vec<_>>()
        .join("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_turn_that_asked_no_model_leaves_the_meter_alone() {
        // claude-agent-acp's answer to `/context`, `/usage` or `/clear`.
        let nothing = json!({"inputTokens": 0, "outputTokens": 0, "cachedReadTokens": 0,
            "cachedWriteTokens": 0, "totalTokens": 0});
        let meter = json!({"sessionUpdate": "usage_update", "used": 41005, "size": 1000000});
        assert_eq!(usage_breakdown_update(&nothing, &[]), None);
        assert_eq!(
            usage_breakdown_update(&nothing, std::slice::from_ref(&meter)),
            None
        );
        assert_eq!(usage_breakdown_update(&json!({}), &[]), None);
        assert_eq!(usage_breakdown_update(&Value::Null, &[]), None);
        // Null for a count the harness does not know is not one.
        let some = json!({"inputTokens": 3, "thoughtTokens": null, "totalTokens": 3});
        let update = usage_breakdown_update(&some, &[meter]).unwrap();
        assert_eq!(
            (&update["used"], &update["size"]),
            (&json!(41005), &json!(1000000))
        );
        assert_eq!(update["_meta"]["usage"], some);
    }

    #[test]
    fn prefers_allow_once_then_reject() {
        let options = vec![
            json!({"optionId": "r", "kind": "reject_once"}),
            json!({"optionId": "a", "kind": "allow_once"}),
        ];
        assert_eq!(
            select_permission_option(&options).unwrap()["optionId"],
            json!("a")
        );
        let only_reject = vec![json!({"optionId": "r", "kind": "reject_always"})];
        assert_eq!(
            select_permission_option(&only_reject).unwrap()["optionId"],
            json!("r")
        );
        assert!(select_permission_option(&[]).is_none());
    }

    /// One ACP agent on a real child process: it answers `initialize`, then
    /// either `session/load` or `session/new` depending on `script`.
    async fn connect(script: &str, resume: Option<&str>) -> (AcpWorkClient, tokio::process::Child) {
        connect_with(script, &[], resume).await
    }

    async fn connect_with(
        script: &str,
        mcp_servers: &[Value],
        resume: Option<&str>,
    ) -> (AcpWorkClient, tokio::process::Child) {
        connect_within(5_000, script, mcp_servers, resume).await
    }

    async fn connect_within(
        timeout_ms: u64,
        script: &str,
        mcp_servers: &[Value],
        resume: Option<&str>,
    ) -> (AcpWorkClient, tokio::process::Child) {
        let mut child = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn stub ACP agent");
        let stdin = child.stdin.take().expect("stub stdin");
        let stdout = child.stdout.take().expect("stub stdout");
        let client = connect_acp_work(
            stdin,
            stdout,
            Some(timeout_ms),
            "/home/agent/workdir",
            mcp_servers,
            resume,
        )
        .await
        .expect("connect");
        (client, child)
    }

    /// Every stub answers with the request's own id, so the client's pending
    /// map finds it however many requests it made first.
    const AGENT_CAN_LOAD: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id" ;;
    *'"method":"session/load"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"resumed"}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fresh"}}\n' "$id" ;;
  esac
done
"#;

    const AGENT_CANNOT_LOAD: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fresh"}}\n' "$id" ;;
  esac
done
"#;

    const AGENT_REFUSES_LOAD: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id" ;;
    *'"method":"session/load"'*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"unknown session"}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fresh"}}\n' "$id" ;;
  esac
done
"#;

    #[tokio::test]
    async fn resumes_the_stored_conversation_when_the_harness_can_load() {
        let (client, _child) = connect(AGENT_CAN_LOAD, Some("previous-1")).await;
        assert_eq!(client.session_id(), "resumed");
        client.close();
    }

    #[tokio::test]
    async fn starts_a_new_conversation_without_a_stored_id() {
        let (client, _child) = connect(AGENT_CAN_LOAD, None).await;
        assert_eq!(client.session_id(), "fresh");
        client.close();
    }

    #[tokio::test]
    async fn starts_a_new_conversation_when_the_harness_cannot_load() {
        let (client, _child) = connect(AGENT_CANNOT_LOAD, Some("previous-1")).await;
        assert_eq!(client.session_id(), "fresh");
        client.close();
    }

    #[tokio::test]
    async fn falls_back_to_a_new_conversation_when_load_is_refused() {
        let (client, _child) = connect(AGENT_REFUSES_LOAD, Some("previous-1")).await;
        assert_eq!(client.session_id(), "fresh");
        client.close();
    }

    #[tokio::test]
    async fn the_mcp_servers_go_with_a_new_and_a_loaded_conversation() {
        // Refuses the load, so one connection makes both calls; keeps them.
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("requests");
        let script = AGENT_REFUSES_LOAD.replace(
            "do\n",
            &format!("do\n  printf '%s\\n' \"$line\" >> '{}'\n", log.display()),
        );
        let servers =
            [json!({"name": "diagram", "command": "/bin/diagram", "args": ["-u"], "env": []})];
        let (client, _child) = connect_with(&script, &servers, Some("previous-1")).await;
        client.close();
        let requests: Vec<Value> = std::fs::read_to_string(&log)
            .expect("requests")
            .lines()
            .map(|line| serde_json::from_str(line).expect("json"))
            .collect();
        for method in ["session/load", "session/new"] {
            let request = requests
                .iter()
                .find(|request| request["method"] == method)
                .unwrap_or_else(|| panic!("no {method}"));
            assert_eq!(request["params"]["mcpServers"], json!(servers), "{method}");
        }
    }

    #[tokio::test]
    async fn a_harness_that_dies_in_the_handshake_fails_at_once() {
        let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id" ;;
    *) exit 1 ;;
  esac
done
"#;
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn stub ACP agent");
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let started = std::time::Instant::now();
        let connected = connect_acp_work(
            stdin,
            stdout,
            None,
            "/home/agent/workdir",
            &[],
            Some("previous-1"),
        )
        .await;
        assert!(connected.is_err());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_slow_mcp_server_does_not_cost_the_conversation() {
        let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id" ;;
    *'"method":"session/load"'*) sleep 3; printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fresh"}}\n' "$id" ;;
  esac
done
"#;
        let servers = [json!({"name": "slow", "command": "/bin/slow", "args": [], "env": []})];
        // The load takes longer than the handshake limit, not than the server's.
        for (servers, expected) in [(&servers[..], "previous-1"), (&[], "fresh")] {
            let (client, _child) = connect_within(2_000, script, servers, Some("previous-1")).await;
            assert_eq!(client.session_id(), expected);
            client.close();
        }
    }

    /// Offers two models in a `model` select and accepts a switch to either;
    /// anything else is refused the way an agent refuses a value.
    const AGENT_WITH_MODEL_SELECT: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fresh","configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"small","options":[{"value":"small","name":"Small"},{"group":"big","name":"Big","options":[{"value":"large","name":"Large"}]}]}]}}\n' "$id" ;;
    *'"method":"session/set_config_option"'*'"value":"large"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"large","options":[{"value":"small","name":"Small"},{"value":"large","name":"Large"}]}]}}\n' "$id" ;;
    *'"method":"session/set_config_option"'*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"no such model"}}\n' "$id" ;;
  esac
done
"#;

    const AGENT_WITH_MODEL_STATE: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fresh","models":{"currentModelId":"a","availableModels":[{"modelId":"a","name":"A"},{"modelId":"b"}]}}}\n' "$id" ;;
    *'"method":"session/set_model"'*'"modelId":"b"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#;

    #[tokio::test]
    async fn a_model_select_is_read_and_switched_with_set_config_option() {
        let (client, _child) = connect(AGENT_WITH_MODEL_SELECT, None).await;
        let models = client.models().expect("models");
        assert_eq!(models.config_id.as_deref(), Some("model"));
        assert_eq!(models.initial.as_deref(), Some("small"));
        let ids: Vec<&str> = models.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["small", "large"], "grouped options are flattened");
        client.set_model("large", 5_000).await.expect("switch");
        assert_eq!(
            client.models().expect("models").initial.as_deref(),
            Some("small"),
            "the starting model is remembered for a bare agent pick"
        );
        let err = client.set_model("huge", 5_000).await.expect_err("refused");
        assert!(err.message.contains("no such model"), "{}", err.message);
        client.close();
    }

    #[tokio::test]
    async fn a_model_state_is_read_and_switched_with_set_model() {
        let (client, _child) = connect(AGENT_WITH_MODEL_STATE, None).await;
        let models = client.models().expect("models");
        assert_eq!(models.config_id, None);
        assert_eq!(models.initial.as_deref(), Some("a"));
        assert_eq!(
            models.models[1].name, "b",
            "a nameless model is named by its id"
        );
        client.set_model("b", 5_000).await.expect("switch");
        client.close();
    }

    #[tokio::test]
    async fn a_harness_without_models_reports_none() {
        let (client, _child) = connect(AGENT_CANNOT_LOAD, None).await;
        assert!(client.models().is_none());
        assert!(client.set_model("x", 1_000).await.is_err());
        client.close();
    }

    /// Answers a prompt the way OpenCode does: the context meter as a
    /// `usage_update`, then the turn's breakdown in the response. A prompt
    /// containing `no-meter` skips the first, `cut-off` ends on the token
    /// limit, and `no-usage` reports nothing.
    const AGENT_WITH_USAGE: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  meter='{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fresh","update":{"sessionUpdate":"usage_update","used":1063,"size":1000000,"cost":{"amount":0.5,"currency":"USD"}}}}'
  usage='"usage":{"inputTokens":3,"outputTokens":60,"totalTokens":1063,"cachedReadTokens":900,"cachedWriteTokens":100}'
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fresh"}}\n' "$id" ;;
    *no-usage*) printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
    *no-meter*) printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn",%s}}\n' "$id" "$usage" ;;
    *cut-off*) printf '%s\n{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"max_tokens",%s}}\n' "$meter" "$id" "$usage" ;;
    *'"method":"session/prompt"'*) printf '%s\n{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn",%s}}\n' "$meter" "$id" "$usage" ;;
  esac
done
"#;

    fn breakdown() -> Value {
        json!({
            "inputTokens": 3, "outputTokens": 60, "totalTokens": 1063,
            "cachedReadTokens": 900, "cachedWriteTokens": 100,
        })
    }

    #[tokio::test]
    async fn a_turns_token_breakdown_follows_its_context_meter() {
        let (client, _child) = connect(AGENT_WITH_USAGE, None).await;
        let live: Arc<Mutex<Vec<Value>>> = Arc::default();
        let sink = live.clone();
        let on_update: UpdateCallback =
            Arc::new(move |update| sink.lock().unwrap().push(update.clone()));

        let result = client.prompt("hi", Some(on_update), Some(5_000)).await;
        assert_eq!(result.stop_reason, "end_turn");
        let meter = json!({
            "sessionUpdate": "usage_update", "used": 1063, "size": 1000000,
            "cost": {"amount": 0.5, "currency": "USD"},
        });
        let mut detailed = meter.clone();
        detailed["_meta"] = json!({"usage": breakdown()});
        assert_eq!(result.updates, vec![meter, detailed]);
        assert_eq!(*live.lock().unwrap(), result.updates, "streamed as well");
        client.close();
    }

    #[tokio::test]
    async fn a_breakdown_reaches_the_client_without_a_meter_and_on_a_failed_turn() {
        let (client, _child) = connect(AGENT_WITH_USAGE, None).await;
        let bare = client.prompt("no-meter", None, Some(5_000)).await;
        assert_eq!(
            bare.updates,
            vec![json!({
                "sessionUpdate": "usage_update", "used": 1063, "size": 0,
                "_meta": {"usage": breakdown()},
            })]
        );

        let cut = client.prompt("cut-off", None, Some(5_000)).await;
        assert_eq!(cut.stop_reason, "error");
        assert_eq!(cut.updates[1]["_meta"]["usage"], breakdown());

        let silent = client.prompt("no-usage", None, Some(5_000)).await;
        assert!(silent.updates.is_empty(), "{:?}", silent.updates);
        client.close();
    }

    /// Works for about 1.5 s on a prompt and sends something every 0.3 s. A
    /// prompt with `hang` gets one update and then nothing.
    const AGENT_THAT_TAKES_ITS_TIME: &str = r#"
update() { printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fresh","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$1"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fresh"}}\n' "$id" ;;
    *hang*) update a ;;
    *'"method":"session/prompt"'*)
      for part in a b c d e; do update "$part"; sleep 0.3; done
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
  esac
done
"#;

    #[tokio::test]
    async fn a_turn_ends_for_silence_and_not_for_its_length() {
        let (client, _child) = connect(AGENT_THAT_TAKES_ITS_TIME, None).await;
        let started = Instant::now();
        let long = client.prompt("work", None, Some(1_000)).await;
        assert_eq!((long.code, long.output.as_str()), (0, "abcde"));
        assert!(started.elapsed() > Duration::from_millis(1_000));

        let hung = client.prompt("hang", None, Some(1_000)).await;
        assert_eq!((hung.code, hung.stop_reason.as_str()), (1, "error"));
        assert_eq!(
            hung.output,
            "the harness stalled: no message for 1000ms after 1 update(s)"
        );
        client.close();
    }

    #[test]
    fn collects_agent_message_text() {
        let updates = vec![
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "he"}}),
            json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "x"}}),
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "llo"}}),
        ];
        assert_eq!(collect_message_text(&updates), "hello");
    }
}

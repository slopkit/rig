//! ACP JSON-RPC bridge: records session updates, replays transcript, and
//! serves the editor/CI JSON-RPC methods.
//!
//! Ported from `runtime/src/acp.ts`. The transport (HTTP POST / WebSocket) is
//! owned by the server; this module holds the protocol logic.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use rig_core::core::time::now_rfc3339_millis;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::harness_runner::HarnessRunResult;
use crate::session::SessionRecord;
use crate::session_logs::{session_log_store, LogAppend, LogStream, SessionLogStore};
use crate::session_part::session_part_from_acp;
use crate::store::SessionUsage;

/// Normalize tool metadata that harnesses disagree about. ACP lets an agent
/// omit `name` and send only a human `title`; the chat renders `name` as the
/// row label, so a spec-compliant harness otherwise shows a sentence where
/// another shows `bash`. Use `kind` for the label and drop a leading verb from
/// the title so `Read src/a.ts` does not read `read Read src/a.ts`.
pub fn normalize_tool_update(mut update: Value) -> Value {
    let Some(update_kind) = update.get("sessionUpdate").and_then(Value::as_str) else {
        return update;
    };
    if update_kind != "tool_call" && update_kind != "tool_call_update" {
        return update;
    }
    let tool_kind = update
        .get("kind")
        .and_then(Value::as_str)
        .map(|value| value.to_ascii_lowercase());
    let raw_name = update
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let Some(name) = canonical_tool_name(&raw_name, tool_kind.as_deref()) else {
        return update;
    };
    update["name"] = Value::String(name.to_string());
    if let Some(title) = update.get("title").and_then(Value::as_str) {
        let mut prefixes = vec![name, raw_name.as_str()];
        if let Some(kind) = tool_kind.as_deref() {
            prefixes.push(kind);
        }
        if let Some(stripped) = strip_tool_verb(title, &prefixes) {
            update["title"] = Value::String(stripped);
        }
    }
    update
}

fn canonical_tool_name(name: &str, kind: Option<&str>) -> Option<&'static str> {
    match name {
        "read" | "read_file" | "readfile" | "view" | "cat" => return Some("read"),
        "edit" | "edit_file" | "write" | "write_file" | "multiedit" | "patch" | "apply_patch" => {
            return Some("edit");
        }
        "bash" | "shell" | "terminal" | "run" | "run_command" | "execute" => return Some("bash"),
        "grep" | "search" => return Some("grep"),
        "glob" | "list" | "ls" => return Some("glob"),
        _ => {}
    }
    match kind? {
        "read" => Some("read"),
        "edit" => Some("edit"),
        "execute" => Some("bash"),
        "search" => Some("grep"),
        "fetch" => Some("read"),
        _ => None,
    }
}

fn strip_tool_verb(title: &str, prefixes: &[&str]) -> Option<String> {
    let trimmed = title.trim();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in prefixes.iter().filter(|prefix| !prefix.is_empty()) {
        let needle = format!("{prefix} ");
        if !lower.starts_with(&needle) {
            continue;
        }
        let rest = trimmed.get(needle.len()..)?.trim_start();
        if !rest.is_empty() {
            return Some(rest.to_string());
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct AcpUpdate {
    pub session_id: String,
    pub update: Value,
    pub at: String,
}

struct Inner {
    /// Updates waiting for the JSON-RPC answer that hands them out
    /// ([`AcpBridge::drain_updates`]).
    pending: HashMap<String, Vec<AcpUpdate>>,
    history: HashMap<String, Vec<AcpUpdate>>,
    /// Sessions whose stored transcript has been pulled into `history`.
    loaded: HashSet<String>,
    subscribers: HashMap<String, broadcast::Sender<Value>>,
    work_replayed: HashSet<String>,
    /// The turn currently running for a session, used to stamp `_meta.turnId`
    /// on every update it produces.
    active_turns: HashMap<String, ActiveTurn>,
    /// Every session's turn starts and ends, for a client that follows many
    /// sessions ([`AcpBridge::turn_events`]).
    turn_events: broadcast::Sender<TurnEvent>,
    /// When each session's running model request went out, as far as its
    /// updates show (see [`precedes_model_request`]).
    request_started: HashMap<String, String>,
    logs: SessionLogStore,
    store: Option<crate::store::SessionStore>,
}

struct ActiveTurn {
    id: String,
    cancel: Arc<tokio::sync::Notify>,
    /// Whether its updates wait in `pending` for the caller.
    buffered: bool,
}

/// A turn started (`stop_reason` is `None`) or ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEvent {
    pub session_id: String,
    pub turn_id: String,
    pub stop_reason: Option<String>,
}

/// The key that marks a [`TurnEvent`] among a session's live updates: it goes
/// out in order with them, is not an ACP update and is never stored.
const TURN_EVENT_KEY: &str = "rigTurn";

/// The turn event a live update stands for, if it is one.
pub fn turn_event(session_id: &str, update: &Value) -> Option<TurnEvent> {
    let event = update.get(TURN_EVENT_KEY)?;
    Some(TurnEvent {
        session_id: session_id.to_string(),
        turn_id: event.get("turnId")?.as_str()?.to_string(),
        stop_reason: event
            .get("stopReason")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

impl Inner {
    fn announce(&self, session_id: &str, turn_id: &str, stop_reason: Option<&str>) {
        if let Some(sender) = self.subscribers.get(session_id) {
            let _ = sender
                .send(json!({TURN_EVENT_KEY: {"turnId": turn_id, "stopReason": stop_reason}}));
        }
        let _ = self.turn_events.send(TurnEvent {
            session_id: session_id.to_string(),
            turn_id: turn_id.to_string(),
            stop_reason: stop_reason.map(str::to_string),
        });
    }
}

#[derive(Clone)]
pub struct AcpBridge {
    inner: Arc<Mutex<Inner>>,
}

impl AcpBridge {
    pub fn new(logs: SessionLogStore) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                pending: HashMap::new(),
                history: HashMap::new(),
                loaded: HashSet::new(),
                subscribers: HashMap::new(),
                work_replayed: HashSet::new(),
                active_turns: HashMap::new(),
                turn_events: broadcast::channel(4096).0,
                request_started: HashMap::new(),
                logs,
                store: None,
            })),
        }
    }

    /// Attach the durable store so subsequent updates persist across restarts.
    pub fn set_store(&self, store: crate::store::SessionStore) {
        self.inner.lock().expect("acp bridge").store = Some(store);
    }

    /// Pull `session_id`'s stored transcript into `history`, once.
    ///
    /// The runtime used to replay every session's transcript at startup, which
    /// cost the whole `session_updates` table in RAM (multi-GB on a busy
    /// runtime) for sessions nothing would ever attach to. A transcript is read
    /// when a client asks for it instead, through the
    /// `idx_session_updates_session` index.
    fn ensure_transcript_loaded(inner: &mut Inner, session_id: &str) {
        if inner.loaded.contains(session_id) {
            return;
        }
        let Some(store) = inner.store.clone() else {
            inner.loaded.insert(session_id.to_string());
            return;
        };
        let Ok(stored) = store.session_updates(session_id) else {
            // Stay unloaded so the next attach retries instead of replaying a
            // transcript that silently stopped where the read failed.
            return;
        };
        let history = inner.history.entry(session_id.to_string()).or_default();
        history.reserve(stored.len());
        for (at, update) in stored {
            history.push(AcpUpdate {
                session_id: session_id.to_string(),
                update: normalize_tool_update(update),
                at,
            });
        }
        inner.loaded.insert(session_id.to_string());
    }

    pub fn push_update(&self, session_id: &str, update: Value) {
        let mut update = normalize_tool_update(update);
        // Stamp the active turn so clients can associate every update with the
        // prompt that produced it. `_meta` is an ACP-reserved field, so an
        // existing `turnId` (e.g. replayed from the harness) is preserved.
        let (sender, logs, store, item, usage) = {
            let mut inner = self.inner.lock().expect("acp bridge");
            if inner.store.is_none() {
                // Nothing to read back later, so the in-memory transcript is
                // the only record of this session.
                inner.loaded.insert(session_id.to_string());
            }
            if let Some(turn_id) = inner.active_turns.get(session_id).map(|turn| &turn.id) {
                stamp_turn(&mut update, turn_id);
            }
            let item = AcpUpdate {
                session_id: session_id.to_string(),
                update,
                at: now_rfc3339_millis(),
            };
            if precedes_model_request(&item.update) {
                inner
                    .request_started
                    .insert(session_id.to_string(), item.at.clone());
            }
            let usage = session_usage(
                &item.update,
                inner.request_started.get(session_id).unwrap_or(&item.at),
            );
            if inner
                .active_turns
                .get(session_id)
                .is_none_or(|turn| turn.buffered)
            {
                inner
                    .pending
                    .entry(session_id.to_string())
                    .or_default()
                    .push(item.clone());
            }
            // A session that has not been read yet will read this update back
            // from the store when a client attaches, so it is not kept here as
            // well. An attached session keeps appending, so its next snapshot
            // includes the update.
            if inner.loaded.contains(session_id) {
                inner
                    .history
                    .entry(session_id.to_string())
                    .or_default()
                    .push(item.clone());
            }
            (
                inner.subscribers.get(session_id).cloned(),
                inner.logs.clone(),
                inner.store.clone(),
                item,
                usage,
            )
        };
        // Persist the transcript update outside the bridge lock.
        if let Some(store) = &store {
            let _ = store.append_session_update(session_id, &item.at, &item.update);
            if let Some(usage) = &usage {
                let _ = store.record_session_usage(session_id, usage);
            }
        }
        // Log outside the bridge lock.
        let part = session_part_from_acp(&item.update);
        logs.append(
            session_id,
            LogAppend {
                stream: LogStream::Session,
                channel: None,
                category: None,
                text: part.text,
                at: None,
                kind: Some(part.kind),
                tool: part.tool,
            },
        );
        if let Some(sender) = sender {
            let _ = sender.send(item.update);
        }
    }

    /// Mark the turn now running for `session_id`. `push_update` stamps every
    /// subsequent update with its id until [`Self::end_turn`]. Returns the
    /// signal [`Self::cancel_turn`] raises.
    pub fn begin_turn(&self, session_id: &str, turn_id: &str) -> Arc<tokio::sync::Notify> {
        let cancel = Arc::new(tokio::sync::Notify::new());
        let mut inner = self.inner.lock().expect("acp bridge");
        inner.active_turns.insert(
            session_id.to_string(),
            ActiveTurn {
                id: turn_id.to_string(),
                cancel: cancel.clone(),
                buffered: true,
            },
        );
        inner.announce(session_id, turn_id, None);
        cancel
    }

    /// Nobody drains the turn now running for `session_id`, so its updates go
    /// to the store and the subscribers only. Kept in `pending`, they would
    /// stay in memory until the session is deleted.
    pub fn stop_buffering(&self, session_id: &str) {
        let mut inner = self.inner.lock().expect("acp bridge");
        if let Some(turn) = inner.active_turns.get_mut(session_id) {
            turn.buffered = false;
        }
    }

    /// The turn running for `session_id` ended with `stop_reason`. No-op when
    /// none runs.
    pub fn end_turn(&self, session_id: &str, stop_reason: &str) {
        let mut inner = self.inner.lock().expect("acp bridge");
        if let Some(turn) = inner.active_turns.remove(session_id) {
            inner.announce(session_id, &turn.id, Some(stop_reason));
        }
    }

    /// Stop `turn_id`, whoever started it. Returns whether it was running.
    pub fn cancel_turn(&self, session_id: &str, turn_id: &str) -> bool {
        let inner = self.inner.lock().expect("acp bridge");
        match inner.active_turns.get(session_id) {
            Some(turn) if turn.id == turn_id => {
                turn.cancel.notify_one();
                true
            }
            _ => false,
        }
    }

    /// The turn currently running for `session_id`, if any.
    pub fn active_turn(&self, session_id: &str) -> Option<String> {
        self.inner
            .lock()
            .expect("acp bridge")
            .active_turns
            .get(session_id)
            .map(|turn| turn.id.clone())
    }

    /// Every session's turn starts and ends from now on.
    pub fn turn_events(&self) -> broadcast::Receiver<TurnEvent> {
        self.inner
            .lock()
            .expect("acp bridge")
            .turn_events
            .subscribe()
    }

    pub fn drain_updates(&self, session_id: &str) -> Vec<AcpUpdate> {
        self.inner
            .lock()
            .expect("acp bridge")
            .pending
            .insert(session_id.to_string(), Vec::new())
            .unwrap_or_default()
    }

    pub fn transcript(&self, session_id: &str) -> Vec<AcpUpdate> {
        let mut inner = self.inner.lock().expect("acp bridge");
        Self::ensure_transcript_loaded(&mut inner, session_id);
        inner.history.get(session_id).cloned().unwrap_or_default()
    }

    /// Drop a deleted session's transcript, so freeing the row frees the memory.
    pub fn clear(&self, session_id: &str) {
        let mut inner = self.inner.lock().expect("acp bridge");
        inner.history.remove(session_id);
        inner.loaded.remove(session_id);
        inner.pending.remove(session_id);
        inner.subscribers.remove(session_id);
        inner.active_turns.remove(session_id);
        inner.request_started.remove(session_id);
        inner.work_replayed.remove(session_id);
    }

    /// Free what a parked session holds in memory. Unlike [`Self::clear`] it
    /// keeps the subscribers, so an attached client still follows the session
    /// once it resumes, and the mark that its first prompt is recorded. The
    /// transcript goes only when the store can give it back.
    pub fn release(&self, session_id: &str) {
        let mut inner = self.inner.lock().expect("acp bridge");
        inner.pending.remove(session_id);
        if inner.store.is_some() {
            inner.history.remove(session_id);
            inner.loaded.remove(session_id);
        }
    }

    pub fn subscribe(&self, session_id: &str) -> broadcast::Receiver<Value> {
        let mut inner = self.inner.lock().expect("acp bridge");
        inner
            .subscribers
            .entry(session_id.to_string())
            .or_insert_with(|| broadcast::channel(1024).0)
            .subscribe()
    }

    /// Subscribe and take the transcript snapshot in one lock.
    ///
    /// A reconnecting client replays the snapshot and then follows the
    /// receiver. Taking both under the same lock means no update is both in
    /// the snapshot and on the receiver, and none falls between the two.
    pub fn subscribe_with_snapshot(
        &self,
        session_id: &str,
    ) -> (broadcast::Receiver<Value>, Vec<AcpUpdate>) {
        let mut inner = self.inner.lock().expect("acp bridge");
        let rx = inner
            .subscribers
            .entry(session_id.to_string())
            .or_insert_with(|| broadcast::channel(1024).0)
            .subscribe();
        Self::ensure_transcript_loaded(&mut inner, session_id);
        let history = inner.history.get(session_id).cloned().unwrap_or_default();
        (rx, history)
    }

    pub fn mark_replayed(&self, session_id: &str) {
        self.inner
            .lock()
            .expect("acp bridge")
            .work_replayed
            .insert(session_id.to_string());
    }

    pub fn is_replayed(&self, session_id: &str) -> bool {
        self.inner
            .lock()
            .expect("acp bridge")
            .work_replayed
            .contains(session_id)
    }
}

static SHARED: OnceLock<AcpBridge> = OnceLock::new();

pub fn acp_bridge() -> &'static AcpBridge {
    SHARED.get_or_init(|| AcpBridge::new(session_log_store().clone()))
}

/// Whether a harness calls its model right after this update: a turn's prompt,
/// or a tool result it hands back.
fn precedes_model_request(update: &Value) -> bool {
    match update["sessionUpdate"].as_str() {
        Some("user_message_chunk") => true,
        Some("tool_call_update") => {
            matches!(update["status"].as_str(), Some("completed" | "failed"))
        }
        _ => false,
    }
}

/// What a `usage_update` says about the session, for `session/list`.
fn session_usage(update: &Value, last_request_at: &str) -> Option<SessionUsage> {
    if update["sessionUpdate"] != "usage_update" {
        return None;
    }
    let mut usage = json!({"used": update["used"], "size": update["size"]});
    if let Some(breakdown) = update["_meta"].get("usage") {
        usage["breakdown"] = breakdown.clone();
    }
    Some(SessionUsage {
        usage,
        last_request_at: last_request_at.to_string(),
    })
}

/// Merge `_meta.turnId` into an update, preserving any other `_meta` keys.
pub fn stamp_turn(update: &mut Value, turn_id: &str) {
    let Value::Object(map) = update else {
        return;
    };
    let meta = map
        .entry("_meta".to_string())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if let Value::Object(meta) = meta {
        meta.insert("turnId".to_string(), Value::String(turn_id.to_string()));
    }
}

/// The `_meta.turnId` an update carries, if any.
pub fn update_turn_id(update: &Value) -> Option<&str> {
    update
        .get("_meta")
        .and_then(|meta| meta.get("turnId"))
        .and_then(Value::as_str)
}

/// Record a user prompt as the first update of a turn.
pub fn begin_session_turn(bridge: &AcpBridge, session_id: &str, prompt: &str) {
    bridge.push_update(
        session_id,
        json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": prompt}}),
    );
}

/// Record the turn's result.
pub fn complete_session_turn(
    bridge: &AcpBridge,
    session_id: &str,
    output: &str,
    updates: Option<&[Value]>,
    streamed_updates: bool,
    is_error: bool,
) {
    // When the harness streamed its updates live (`on_update` already pushed
    // them into the bridge), pushing them again here would duplicate the turn
    // in the transcript. Only record collected updates for harnesses that did
    // not stream (e.g. argv runs, where `output` is the only copy). A streamed
    // turn that produced no updates (e.g. an ACP timeout) still carries its
    // failure in `output`, so fall back to recording that. A failed turn always
    // records an error-marked chunk so the transcript shows the failure.
    let has_updates = updates.map(|items| !items.is_empty()).unwrap_or(false);
    if !streamed_updates || !has_updates || is_error {
        push_work_updates(bridge, session_id, output, updates, is_error);
    }
    bridge.mark_replayed(session_id);
}

/// A transcript chunk the client can render as an error. `_meta.error` is the
/// marker; the content text is the detail.
pub const ERROR_META_KEY: &str = "error";

fn push_work_updates(
    bridge: &AcpBridge,
    session_id: &str,
    output: &str,
    updates: Option<&[Value]>,
    is_error: bool,
) {
    let had_updates = updates.map(|items| !items.is_empty()).unwrap_or(false);
    if let Some(updates) = updates {
        for update in updates {
            bridge.push_update(session_id, update.clone());
        }
    }
    // With updates already recorded, only a failed turn adds an error chunk.
    if had_updates && !is_error {
        return;
    }
    let text = if output.is_empty() {
        "(empty)".to_string()
    } else {
        output.to_string()
    };
    let mut chunk = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": text},
    });
    if is_error {
        chunk["_meta"] = json!({ ERROR_META_KEY: true });
    }
    bridge.push_update(session_id, chunk);
}

fn prompt_text(params: &Value) -> Option<String> {
    if let Some(text) = params.as_str() {
        return Some(text.to_string());
    }
    let prompt = params.get("prompt")?;
    if let Some(text) = prompt.as_str() {
        return Some(text.to_string());
    }
    if let Some(items) = prompt.as_array() {
        return Some(
            items
                .iter()
                .map(|item| {
                    item.get("text")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| item.to_string())
                })
                .collect::<Vec<_>>()
                .join(""),
        );
    }
    None
}

/// Run one JSON-RPC request against a session, using `run_prompt` to drive the
/// turn (the server wires this to the sessions registry).
pub async fn handle_acp_request<F, Fut>(
    bridge: &AcpBridge,
    session: &SessionRecord,
    request: &Value,
    run_prompt: F,
) -> Value
where
    F: FnOnce(String, Option<Value>) -> Fut,
    Fut: std::future::Future<Output = HarnessRunResult>,
{
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32600, "message": "Invalid Request"}});
    };
    let params = request.get("params").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": true,
                    "promptCapabilities": {"image": false, "audio": false, "embeddedContext": true}
                },
                "agentInfo": {
                    "name": "rig-runtime",
                    "version": crate::version::runtime_version(),
                    "sessionId": session.id,
                    "agent": session.agent,
                    "backend": session.backend,
                }
            }
        }),
        "session/new" => {
            replay_session_work(bridge, session);
            let updates: Vec<Value> = bridge
                .drain_updates(&session.id)
                .into_iter()
                .map(|u| u.update)
                .collect();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"sessionId": session.id, "name": session.name, "agent": session.agent, "updates": updates}
            })
        }
        "session/load" => {
            replay_session_work(bridge, session);
            let updates: Vec<Value> = bridge
                .transcript(&session.id)
                .into_iter()
                .map(|u| u.update)
                .collect();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"sessionId": session.id, "name": session.name, "agent": session.agent, "updates": updates}
            })
        }
        "session/prompt" => {
            let prompt = prompt_text(&params)
                .or_else(|| session.work.as_ref().and_then(|w| w.prompt.clone()))
                .unwrap_or_default();
            let context = session.work.as_ref().and_then(|w| w.context.clone());
            let result = run_prompt(prompt, context).await;
            let updates: Vec<Value> = bridge
                .drain_updates(&session.id)
                .into_iter()
                .map(|u| u.update)
                .collect();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"stopReason": result.stop_reason, "updates": updates}
            })
        }
        "session/cancel" => json!({"jsonrpc": "2.0", "id": id, "result": Value::Null}),
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": format!("Method not found: {other}")}
        }),
    }
}

fn replay_session_work(bridge: &AcpBridge, session: &SessionRecord) {
    let already = bridge.is_replayed(&session.id);
    if let Some(prompt) = session.work.as_ref().and_then(|w| w.prompt.clone()) {
        if !already {
            bridge.mark_replayed(&session.id);
            bridge.push_update(
                &session.id,
                json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": prompt}}),
            );
            bridge.push_update(
                &session.id,
                json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": format!(
                        "[rig-runtime/{}] session {} ready for agent '{}'.",
                        session.backend,
                        session.name.clone().unwrap_or_else(|| session.id.clone()),
                        session.agent
                    )},
                }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unattached_session_keeps_no_transcript_and_attaching_reloads_it_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::SessionStore::open(dir.path()).unwrap();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.set_store(store);
        for text in ["one", "two"] {
            bridge.push_update(
                "s1",
                json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
            );
        }
        // Nobody attached, so the transcript lives only in the store.
        assert!(bridge.inner.lock().unwrap().history.is_empty());

        let texts: Vec<String> = bridge
            .transcript("s1")
            .into_iter()
            .map(|update| {
                update.update["content"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        assert_eq!(texts, ["one", "two"]);

        // Once attached, later turns append to the snapshot instead of waiting
        // for the next restart to read them back.
        bridge.push_update(
            "s1",
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "three"}}),
        );
        let texts: Vec<String> = bridge
            .transcript("s1")
            .into_iter()
            .map(|update| {
                update.update["content"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        assert_eq!(texts, ["one", "two", "three"]);
    }

    #[test]
    fn a_usage_report_dates_the_model_request_behind_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::SessionStore::open(dir.path()).unwrap();
        let record =
            SessionRecord::new("s1".into(), None, "oracle".into(), "nix".into(), "t".into());
        store.upsert(&record).unwrap();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.set_store(store.clone());
        // Each update gets its own millisecond, so the times tell them apart.
        let push = |update: Value| {
            std::thread::sleep(std::time::Duration::from_millis(3));
            bridge.push_update("s1", update);
            bridge.transcript("s1").last().unwrap().at.clone()
        };
        let meter = |used: u64| json!({"sessionUpdate": "usage_update", "used": used, "size": 100});

        let asked = push(json!({"sessionUpdate": "user_message_chunk"}));
        push(json!({"sessionUpdate": "agent_message_chunk"}));
        push(meter(10));
        let report = store.session_usage().unwrap()["s1"].clone();
        assert_eq!(report.last_request_at, asked);
        assert_eq!(report.usage, json!({"used": 10, "size": 100}));

        // A tool result starts the next request; a running tool does not.
        push(json!({"sessionUpdate": "user_message_chunk"}));
        let answered = push(json!({"sessionUpdate": "tool_call_update", "status": "completed"}));
        push(json!({"sessionUpdate": "tool_call_update", "status": "in_progress"}));
        let mut detailed = meter(30);
        detailed["_meta"] = json!({"usage": {"inputTokens": 3, "cachedReadTokens": 27}});
        push(detailed);
        let report = store.session_usage().unwrap()["s1"].clone();
        assert_eq!(report.last_request_at, answered);
        assert_eq!(
            report.usage,
            json!({
                "used": 30, "size": 100,
                "breakdown": {"inputTokens": 3, "cachedReadTokens": 27},
            })
        );

        // The next turn's meter does not keep this turn's breakdown.
        push(json!({"sessionUpdate": "user_message_chunk"}));
        push(meter(40));
        let report = store.session_usage().unwrap()["s1"].clone();
        assert_eq!(report.usage, json!({"used": 40, "size": 100}));
    }

    #[test]
    fn push_records_history_and_drains() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs.clone());
        bridge.push_update("s1", json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}));
        assert_eq!(bridge.transcript("s1").len(), 1);
        assert_eq!(bridge.drain_updates("s1").len(), 1);
        assert_eq!(bridge.drain_updates("s1").len(), 0);
        assert_eq!(logs.backlog("s1", Some(LogStream::Session)).len(), 1);
    }

    #[test]
    fn a_released_session_keeps_its_clients_and_records_its_first_prompt_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::SessionStore::open(dir.path()).unwrap();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.set_store(store);
        let mut session =
            SessionRecord::new("s1".into(), None, "a".into(), "nix".into(), "t".into());
        session.work = Some(rig_core::session_wire::SessionWork {
            prompt: Some("first".into()),
            context: None,
        });
        replay_session_work(&bridge, &session);
        let (mut client, before) = bridge.subscribe_with_snapshot("s1");
        assert_eq!(before.len(), 2, "the prompt and the ready line");

        bridge.release("s1");
        {
            let inner = bridge.inner.lock().unwrap();
            assert!(!inner.pending.contains_key("s1"));
            assert!(!inner.history.contains_key("s1"));
        }

        replay_session_work(&bridge, &session);
        bridge.push_update("s1", json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "back"}}));
        let live = client.try_recv().expect("the client still follows");
        assert_eq!(live["content"]["text"], "back");
        let texts: Vec<Value> = bridge
            .transcript("s1")
            .into_iter()
            .map(|update| update.update["content"]["text"].clone())
            .collect();
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert_eq!((&texts[0], &texts[2]), (&json!("first"), &json!("back")));
    }

    #[test]
    fn a_background_turn_leaves_an_undrained_answer_alone() {
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        let answer = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "answer"}});
        bridge.begin_turn("s1", "prompt");
        bridge.push_update("s1", answer);
        bridge.end_turn("s1", "end_turn");
        // The next turn is admitted before the prompt's caller has drained.
        bridge.begin_turn("s1", "webhook");
        bridge.stop_buffering("s1");
        bridge.push_update("s1", json!({"sessionUpdate": "agent_thought_chunk"}));
        bridge.end_turn("s1", "end_turn");

        let drained = bridge.drain_updates("s1");
        assert_eq!(drained.len(), 1, "{drained:?}");
        assert_eq!(drained[0].update["content"]["text"], "answer");
    }

    #[test]
    fn a_release_without_a_store_keeps_the_only_transcript() {
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.push_update("s1", json!({"sessionUpdate": "agent_message_chunk"}));
        bridge.release("s1");
        assert_eq!(bridge.transcript("s1").len(), 1);
        assert!(bridge.drain_updates("s1").is_empty());
    }

    #[test]
    fn active_turn_stamps_every_update() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs);
        bridge.begin_turn("s1", "turn-1");
        assert_eq!(bridge.active_turn("s1").as_deref(), Some("turn-1"));
        bridge.push_update("s1", json!({"sessionUpdate": "agent_message_chunk"}));
        bridge.push_update("s1", json!({"sessionUpdate": "agent_thought_chunk"}));
        bridge.end_turn("s1", "end_turn");
        bridge.push_update("s1", json!({"sessionUpdate": "agent_message_chunk"}));

        let history = bridge.transcript("s1");
        assert_eq!(update_turn_id(&history[0].update), Some("turn-1"));
        assert_eq!(update_turn_id(&history[1].update), Some("turn-1"));
        assert_eq!(update_turn_id(&history[2].update), None);
        assert!(bridge.active_turn("s1").is_none());
    }

    #[tokio::test]
    async fn a_turn_announces_its_start_and_end_around_its_updates() {
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        let mut session = bridge.subscribe("s1");
        let mut all = bridge.turn_events();
        let cancel = bridge.begin_turn("s1", "t1");
        bridge.push_update("s1", json!({"sessionUpdate": "agent_message_chunk"}));
        assert!(!bridge.cancel_turn("s1", "t0"), "another turn's id");
        assert!(bridge.cancel_turn("s1", "t1"));
        cancel.notified().await;
        bridge.end_turn("s1", "cancelled");
        bridge.end_turn("s1", "end_turn");

        let started = TurnEvent {
            session_id: "s1".into(),
            turn_id: "t1".into(),
            stop_reason: None,
        };
        let ended = TurnEvent {
            stop_reason: Some("cancelled".into()),
            ..started.clone()
        };
        let first = session.try_recv().expect("start");
        assert_eq!(turn_event("s1", &first), Some(started.clone()));
        let update = session.try_recv().expect("update");
        assert_eq!(turn_event("s1", &update), None);
        let last = session.try_recv().expect("end");
        assert_eq!(turn_event("s1", &last), Some(ended.clone()));
        assert!(session.try_recv().is_err(), "a turn ends once");
        assert_eq!(all.try_recv().expect("start"), started);
        assert_eq!(all.try_recv().expect("end"), ended);
        assert_eq!(bridge.transcript("s1").len(), 1, "events are not stored");
    }

    #[test]
    fn subscribe_with_snapshot_splits_history_from_live_updates() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs);
        bridge.push_update(
            "s1",
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "before"}}),
        );

        let (mut rx, history) = bridge.subscribe_with_snapshot("s1");
        assert_eq!(history.len(), 1, "the snapshot holds what already happened");

        bridge.push_update(
            "s1",
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "after"}}),
        );
        let live = rx
            .try_recv()
            .expect("the update after the snapshot is live");
        assert_eq!(live["content"]["text"], json!("after"));
        assert!(
            rx.try_recv().is_err(),
            "the snapshot update is not replayed on the live receiver"
        );
    }

    #[test]
    fn stamp_turn_preserves_existing_meta() {
        let mut update = json!({"sessionUpdate": "plan", "_meta": {"error": true}});
        stamp_turn(&mut update, "t1");
        assert_eq!(update["_meta"]["error"], json!(true));
        assert_eq!(update["_meta"]["turnId"], json!("t1"));
    }

    #[test]
    fn complete_turn_records_updates_when_not_streamed() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs.clone());
        let update = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}});
        complete_session_turn(
            &bridge,
            "s1",
            "hi",
            Some(std::slice::from_ref(&update)),
            false,
            false,
        );
        assert_eq!(logs.backlog("s1", Some(LogStream::Session)).len(), 1);
    }

    #[test]
    fn complete_turn_does_not_duplicate_streamed_updates() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs.clone());
        let update = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}});
        // Simulate the live `on_update` push that happens during the harness run.
        bridge.push_update("s1", update.clone());
        complete_session_turn(
            &bridge,
            "s1",
            "hi",
            Some(std::slice::from_ref(&update)),
            true,
            false,
        );
        assert_eq!(logs.backlog("s1", Some(LogStream::Session)).len(), 1);
    }

    #[test]
    fn complete_turn_records_error_output_when_streamed_without_updates() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs.clone());
        complete_session_turn(&bridge, "s1", "acp work timeout", Some(&[]), true, true);
        let history = bridge.transcript("s1");
        assert_eq!(history.len(), 1);
        assert!(history[0].update["content"]["text"]
            .as_str()
            .unwrap()
            .contains("acp work timeout"));
        assert_eq!(history[0].update["_meta"][ERROR_META_KEY], json!(true));
    }

    #[test]
    fn complete_turn_marks_a_failed_chunk_as_an_error() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs.clone());
        complete_session_turn(&bridge, "s1", "boom", None, false, true);
        let history = bridge.transcript("s1");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].update["sessionUpdate"], "agent_message_chunk");
        assert_eq!(history[0].update["_meta"][ERROR_META_KEY], json!(true));
        assert!(history[0].update["content"]["text"]
            .as_str()
            .unwrap()
            .contains("boom"));
    }

    #[test]
    fn prompt_text_reads_string_and_blocks() {
        assert_eq!(
            prompt_text(&json!({"prompt": "hi"})),
            Some("hi".to_string())
        );
        assert_eq!(
            prompt_text(&json!({"prompt": [{"text": "a"}, {"text": "b"}]})),
            Some("ab".to_string())
        );
        assert_eq!(prompt_text(&json!("direct")), Some("direct".to_string()));
    }

    #[test]
    fn a_tool_name_falls_back_to_the_kind() {
        let update = normalize_tool_update(json!({
            "sessionUpdate": "tool_call",
            "title": "Read src/a.ts",
            "kind": "read",
        }));
        assert_eq!(update["name"], json!("read"));
        assert_eq!(update["title"], json!("src/a.ts"));
    }

    #[test]
    fn a_tool_name_alias_is_canonicalized() {
        for (input, expected) in [
            ("read_file", "read"),
            ("Bash", "bash"),
            ("execute", "bash"),
            ("search", "grep"),
            ("apply_patch", "edit"),
        ] {
            let update = normalize_tool_update(json!({
                "sessionUpdate": "tool_call",
                "name": input,
                "kind": "read",
            }));
            assert_eq!(update["name"], json!(expected), "{input}");
        }
    }

    #[test]
    fn a_human_title_keeps_its_verb_when_it_is_not_the_tool_name() {
        let update = normalize_tool_update(json!({
            "sessionUpdate": "tool_call",
            "title": "Run tests",
            "kind": "execute",
        }));
        assert_eq!(update["name"], json!("bash"));
        assert_eq!(update["title"], json!("Run tests"));
    }

    #[test]
    fn a_non_tool_update_is_unchanged() {
        let update = json!({"sessionUpdate": "agent_message_chunk", "name": "read"});
        assert_eq!(normalize_tool_update(update.clone()), update);
    }
}

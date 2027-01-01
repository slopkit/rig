//! ACP JSON-RPC bridge: records session updates, replays transcript, and
//! serves the editor/CI JSON-RPC methods.
//!
//! Ported from `runtime/src/acp.ts`. The transport (HTTP POST / WebSocket) is
//! owned by the server; this module holds the protocol logic.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;
use rig_core::core::time::now_rfc3339_millis;
use rig_core::session_wire::PromptAuthor;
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
    history: HashMap<String, Vec<Arc<AcpUpdate>>>,
    /// Sessions whose stored transcript has been pulled into `history`.
    loaded: HashSet<String>,
    /// Held by the one that pulls a session's transcript, for as long as it
    /// does. Removed when the session is deleted meanwhile.
    loading: HashMap<String, Arc<Mutex<()>>>,
    subscribers: HashMap<String, broadcast::Sender<Value>>,
    /// Those that know their position ([`AcpBridge::follow`]). They get what is
    /// stored, as it is stored, so they have a channel of their own.
    followers: HashMap<String, broadcast::Sender<Numbered>>,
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
    /// Text of running turns that `store` does not hold yet, by session.
    unstored: HashMap<String, UnstoredText>,
    /// The runtime is shutting down: store every update as it arrives.
    closing: bool,
}

/// What a client that knows its position gets: a row of the transcript, or a
/// [`TurnEvent`].
#[derive(Debug, Clone)]
pub struct Numbered {
    pub update: Value,
    /// The row's number in the session's transcript, from 1, and for a turn event
    /// the number of the last row before it. `None` when the store failed.
    pub position: Option<u64>,
}

/// Most text one merged transcript row holds, in UTF-16 code units. slopkit/mem
/// cuts each stored chunk there (`turns_from_updates` in `transcript/rig.rs`
/// calls `utf16_prefix(.., 200)`), so a longer row would lose text in mem.
const TEXT_ROW_UNITS: usize = 200;

/// The longest text waits for more before it is stored, so a crash costs a
/// turn without a resume cursor at most this much.
const TEXT_ROW_WAIT: Duration = Duration::from_secs(1);

/// Consecutive text chunks of one turn, on their way to one transcript row.
struct UnstoredText {
    /// When its first chunk arrived.
    at: String,
    since: Instant,
    /// The first chunk, its text extended by the ones after it.
    update: Value,
    units: usize,
}

/// The kind and text of a message or thought chunk that holds nothing but text
/// and its turn's id. Any other field (an error mark, a message id) says
/// something about that one chunk, so it keeps its own row.
fn plain_text(update: &Value) -> Option<(&str, &str)> {
    let fields = update.as_object()?;
    let kind = fields.get("sessionUpdate")?.as_str()?;
    let content = fields.get("content")?.as_object()?;
    let meta = fields.get("_meta")?.as_object()?;
    let plain = matches!(kind, "agent_message_chunk" | "agent_thought_chunk")
        && fields.len() == 3
        && content.len() == 2
        && content.get("type")? == "text"
        && meta.len() == 1
        && meta.contains_key("turnId");
    plain.then_some((kind, content.get("text")?.as_str()?))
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
        if self.is_followed(session_id) {
            let event = json!({TURN_EVENT_KEY: {"turnId": turn_id, "stopReason": stop_reason}});
            self.tell_followers(session_id, &event, self.count(session_id).ok());
        }
        let _ = self.turn_events.send(TurnEvent {
            session_id: session_id.to_string(),
            turn_id: turn_id.to_string(),
            stop_reason: stop_reason.map(str::to_string),
        });
    }

    fn is_followed(&self, session_id: &str) -> bool {
        self.followers
            .get(session_id)
            .is_some_and(|sender| sender.receiver_count() > 0)
    }

    fn tell_followers(&self, session_id: &str, update: &Value, position: Option<u64>) {
        if !self.is_followed(session_id) {
            return;
        }
        if let Some(sender) = self.followers.get(session_id) {
            let _ = sender.send(Numbered {
                update: update.clone(),
                position,
            });
        }
    }

    /// How many rows the session's transcript has.
    fn count(&self, session_id: &str) -> Result<u64, RigError> {
        match &self.store {
            Some(store) => store.count_session_updates(session_id),
            None => Ok(self
                .history
                .get(session_id)
                .map_or(0, |all| all.len() as u64)),
        }
    }

    /// Store one row and send it to the clients that follow by position.
    fn append(&self, session_id: &str, at: &str, update: &Value) {
        let Some(store) = &self.store else {
            return;
        };
        let position = store.append_session_update(session_id, at, update).ok();
        self.tell_followers(session_id, update, position);
    }

    /// Write `item` to the store. A running turn's plain text waits for more of
    /// it; anything else is stored behind the text before it. Returns whether
    /// `item` is the first text of a new row, which then needs a time limit.
    fn persist(&mut self, item: &AcpUpdate) -> bool {
        if self.store.is_none() {
            // Every update is a row of the transcript in memory.
            let position = self.count(&item.session_id).ok();
            self.tell_followers(&item.session_id, &item.update, position);
            return false;
        }
        let text = plain_text(&item.update)
            .filter(|_| !self.closing && self.active_turns.contains_key(&item.session_id))
            .map(|(kind, text)| (kind, text, text.encode_utf16().count()));
        if let (Some((kind, text, units)), Some(row)) =
            (text, self.unstored.get_mut(&item.session_id))
        {
            let continues = row.update["sessionUpdate"] == kind
                && row.update["_meta"] == item.update["_meta"]
                && row.units + units <= TEXT_ROW_UNITS;
            if let (true, Value::String(stored)) = (continues, &mut row.update["content"]["text"]) {
                stored.push_str(text);
                row.units += units;
                return false;
            }
        }
        self.store_text(&item.session_id);
        if let Some((_, _, units)) = text.filter(|(_, _, units)| *units < TEXT_ROW_UNITS) {
            self.unstored.insert(
                item.session_id.clone(),
                UnstoredText {
                    at: item.at.clone(),
                    since: Instant::now(),
                    update: item.update.clone(),
                    units,
                },
            );
            return true;
        }
        self.append(&item.session_id, &item.at, &item.update);
        false
    }

    /// Store the text of `session_id` that still waits for more.
    fn store_text(&mut self, session_id: &str) {
        if let Some(row) = self.unstored.remove(session_id) {
            self.append(session_id, &row.at, &row.update);
        }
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
                loading: HashMap::new(),
                subscribers: HashMap::new(),
                followers: HashMap::new(),
                work_replayed: HashSet::new(),
                active_turns: HashMap::new(),
                turn_events: broadcast::channel(4096).0,
                request_started: HashMap::new(),
                logs,
                store: None,
                unstored: HashMap::new(),
                closing: false,
            })),
        }
    }

    /// Attach the durable store so subsequent updates persist across restarts.
    pub fn set_store(&self, store: crate::store::SessionStore) {
        self.inner.lock().expect("acp bridge").store = Some(store);
    }

    /// Store the text of `session_id` that still waits for more. Call it before
    /// reading the session's stored transcript or saving a resume cursor.
    pub fn flush(&self, session_id: &str) {
        self.inner
            .lock()
            .expect("acp bridge")
            .store_text(session_id);
    }

    /// The runtime is about to exit: store all waiting text, and from now on
    /// every update as it arrives.
    pub fn close(&self) {
        let mut inner = self.inner.lock().expect("acp bridge");
        inner.closing = true;
        let sessions: Vec<String> = inner.unstored.keys().cloned().collect();
        for session_id in sessions {
            inner.store_text(&session_id);
        }
    }

    /// Store the row `session_id` just started once [`TEXT_ROW_WAIT`] is over,
    /// unless it is stored by then. A newer row has its own limit.
    fn limit_wait(&self, session_id: &str) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (bridge, session_id) = (self.clone(), session_id.to_string());
        runtime.spawn(async move {
            tokio::time::sleep(TEXT_ROW_WAIT).await;
            let mut inner = bridge.inner.lock().expect("acp bridge");
            if inner
                .unstored
                .get(&session_id)
                .is_some_and(|row| row.since.elapsed() >= TEXT_ROW_WAIT)
            {
                inner.store_text(&session_id);
            }
        });
    }

    /// The lock, with `session_id`'s stored transcript in `history`. It is
    /// pulled in once.
    ///
    /// The runtime used to replay every session's transcript at startup, which
    /// cost the whole `session_updates` table in RAM (multi-GB on a busy
    /// runtime) for sessions nothing would ever attach to. A transcript is read
    /// when a client asks for it instead, through the
    /// `idx_session_updates_session` index.
    ///
    /// Every update of every session takes this lock, so a long transcript is
    /// read and decoded without it. Only what was stored meanwhile is read
    /// under it.
    fn with_transcript(&self, session_id: &str) -> MutexGuard<'_, Inner> {
        let lock = || self.inner.lock().expect("acp bridge");
        loop {
            let loading = {
                let mut inner = lock();
                if inner.loaded.contains(session_id) {
                    return inner;
                }
                if inner.store.is_none() {
                    inner.loaded.insert(session_id.to_string());
                    return inner;
                }
                Arc::clone(inner.loading.entry(session_id.to_string()).or_default())
            };
            // Clients that open the same session wait for the first one's read.
            let _one = loading.lock().unwrap_or_else(|e| e.into_inner());
            let store = {
                let mut inner = lock();
                let store = match &inner.store {
                    Some(store) if !inner.loaded.contains(session_id) => store.clone(),
                    _ => return inner,
                };
                let current = inner
                    .loading
                    .entry(session_id.to_string())
                    .or_insert_with(|| loading.clone());
                // That read ended, its transcript was released, and the next
                // client already waits for a read of its own: join it.
                if !Arc::ptr_eq(current, &loading) {
                    continue;
                }
                store
            };
            return self.load_transcript(session_id, &loading, &store);
        }
    }

    /// Read the transcript into `history`, for [`Self::with_transcript`] and
    /// with its `loading` lock held.
    fn load_transcript(
        &self,
        session_id: &str,
        loading: &Arc<Mutex<()>>,
        store: &crate::store::SessionStore,
    ) -> MutexGuard<'_, Inner> {
        let rows = |after, until| -> Result<Vec<Arc<AcpUpdate>>, RigError> {
            let rows = store.session_updates_between(session_id, after, until)?;
            let rows = rows.into_iter().map(|(at, update)| {
                Arc::new(AcpUpdate {
                    session_id: session_id.to_string(),
                    update: normalize_tool_update(update),
                    at,
                })
            });
            Ok(rows.collect())
        };
        let read = rows(0, u64::MAX);
        let mut inner = self.inner.lock().expect("acp bridge");
        let mine = |current| Arc::ptr_eq(current, loading);
        if !inner.loading.get(session_id).is_some_and(mine) {
            // Deleted meanwhile.
            return inner;
        }
        inner.loading.remove(session_id);
        inner.store_text(session_id);
        let all = read.and_then(|mut all| {
            all.extend(rows(all.len() as u64, u64::MAX)?);
            Ok(all)
        });
        let Ok(all) = all else {
            // Stay unloaded so the next attach retries instead of replaying a
            // transcript that silently stopped where the read failed.
            return inner;
        };
        inner.history.insert(session_id.to_string(), all);
        inner.loaded.insert(session_id.to_string());
        inner
    }

    pub fn push_update(&self, session_id: &str, update: Value) {
        let mut update = normalize_tool_update(update);
        // Stamp the active turn so clients can associate every update with the
        // prompt that produced it. `_meta` is an ACP-reserved field, so an
        // existing `turnId` (e.g. replayed from the harness) is preserved.
        let (logs, store, item, usage, new_row) = {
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
                    .push(Arc::new(item.clone()));
            }
            // Store and send under the lock that `subscribe_with_snapshot`
            // takes: a client that attaches now finds this update either in
            // its snapshot or on its receiver, never in both or in neither.
            let new_row = inner.persist(&item);
            if let Some(sender) = inner.subscribers.get(session_id) {
                let _ = sender.send(item.update.clone());
            }
            (
                inner.logs.clone(),
                inner.store.clone(),
                item,
                usage,
                new_row,
            )
        };
        if new_row {
            self.limit_wait(session_id);
        }
        if let (Some(store), Some(usage)) = (&store, &usage) {
            let _ = store.record_session_usage(session_id, usage);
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
    }

    /// Mark the turn now running for `session_id`. `push_update` stamps every
    /// subsequent update with its id until [`Self::end_turn`]. Returns the
    /// signal [`Self::cancel_turn`] raises.
    pub fn begin_turn(&self, session_id: &str, turn_id: &str) -> Arc<tokio::sync::Notify> {
        let cancel = Arc::new(tokio::sync::Notify::new());
        let mut inner = self.inner.lock().expect("acp bridge");
        inner.store_text(session_id);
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
        inner.store_text(session_id);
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

    pub fn transcript(&self, session_id: &str) -> Vec<Arc<AcpUpdate>> {
        let inner = self.with_transcript(session_id);
        inner.history.get(session_id).cloned().unwrap_or_default()
    }

    /// Drop a deleted session's transcript, so freeing the row frees the memory.
    /// Text not stored yet goes too: written later, it would be a row without
    /// a session.
    pub fn clear(&self, session_id: &str) {
        let mut inner = self.inner.lock().expect("acp bridge");
        inner.unstored.remove(session_id);
        inner.history.remove(session_id);
        inner.loaded.remove(session_id);
        inner.loading.remove(session_id);
        inner.pending.remove(session_id);
        inner.subscribers.remove(session_id);
        inner.followers.remove(session_id);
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
    ) -> (broadcast::Receiver<Value>, Vec<Arc<AcpUpdate>>) {
        let mut inner = self.with_transcript(session_id);
        let rx = inner
            .subscribers
            .entry(session_id.to_string())
            .or_insert_with(|| broadcast::channel(1024).0)
            .subscribe();
        let history = inner.history.get(session_id).cloned().unwrap_or_default();
        (rx, history)
    }

    /// Follow the session by position: every row that is stored from now on, and
    /// its turns' starts and ends, in order. Answers how many rows there are now.
    /// Those are for [`Self::updates_between`]; none of them comes here, and
    /// every later one does.
    ///
    /// A running turn's text comes when it is stored, up to [`TEXT_ROW_WAIT`]
    /// after its first chunk. What waits at this moment is stored now.
    pub fn follow(
        &self,
        session_id: &str,
    ) -> Result<(broadcast::Receiver<Numbered>, u64), RigError> {
        let mut inner = self.inner.lock().expect("acp bridge");
        inner.store_text(session_id);
        let total = inner.count(session_id)?;
        let rx = inner
            .followers
            .entry(session_id.to_string())
            .or_insert_with(|| broadcast::channel(1024).0)
            .subscribe();
        Ok((rx, total))
    }

    /// The rows of the session's transcript behind position `after` up to
    /// `until`, each with its own. Reads only those: a long transcript is not
    /// loaded into memory for a client that has most of it.
    pub fn updates_between(
        &self,
        session_id: &str,
        after: u64,
        until: u64,
    ) -> Result<Vec<(u64, Value)>, RigError> {
        if until <= after {
            return Ok(Vec::new());
        }
        let store = {
            let inner = self.inner.lock().expect("acp bridge");
            let Some(store) = inner.store.clone() else {
                let all = inner.history.get(session_id).into_iter().flatten();
                return Ok((1..=until)
                    .zip(all.map(|item| item.update.clone()))
                    .filter(|(position, _)| *position > after)
                    .collect());
            };
            store
        };
        let updates = store.session_updates_between(session_id, after, until)?;
        let updates = updates
            .into_iter()
            .map(|(_, update)| normalize_tool_update(update));
        Ok((after + 1..=until).zip(updates).collect())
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

/// Record a user prompt as the first update of a turn, with who wrote it when
/// the client said so.
pub fn begin_session_turn(
    bridge: &AcpBridge,
    session_id: &str,
    prompt: &str,
    author: Option<&PromptAuthor>,
) {
    let mut update = json!({
        "sessionUpdate": "user_message_chunk",
        "content": {"type": "text", "text": prompt},
    });
    if let Some(author) = author {
        update["_meta"] = json!({ "author": author });
    }
    bridge.push_update(session_id, update);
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
        let unrecorded = updates.filter(|_| !streamed_updates);
        push_work_updates(bridge, session_id, output, unrecorded, is_error);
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
                .map(|u| u.update.clone())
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
            let author = session.work.as_ref().and_then(|w| w.author.as_ref());
            begin_session_turn(bridge, &session.id, &prompt, author);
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

    /// Clients open a session again and again while it writes. Each gets every
    /// update once: in the snapshot or live, in order.
    #[test]
    fn a_transcript_that_grows_while_it_loads_is_whole() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::SessionStore::open(dir.path()).unwrap();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.set_store(store);
        let push = |n: usize| {
            bridge.push_update("s1", json!({"sessionUpdate": "tool_call", "toolCallId": n}));
        };
        let (stored, all) = (600, 1_200);
        (0..stored).for_each(push);
        std::thread::scope(|scope| {
            scope.spawn(|| (stored..all).for_each(push));
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..100 {
                        bridge.release("s1");
                        let (mut live, before) = bridge.subscribe_with_snapshot("s1");
                        let mut next = 0;
                        let mut take = |update: &Value| {
                            assert_eq!(update["toolCallId"], next);
                            next += 1;
                        };
                        before.iter().for_each(|item| take(&item.update));
                        while let Ok(update) = live.try_recv() {
                            take(&update);
                        }
                        assert!(next >= stored);
                    }
                });
            }
        });
        assert_eq!(bridge.transcript("s1").len(), all);
        assert!(bridge.inner.lock().unwrap().loading.is_empty());
    }

    /// The first read ended and its transcript was released again, while one
    /// client waited for it and the next one started over.
    #[test]
    fn a_client_that_waited_joins_the_read_that_started_since() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.set_store(crate::store::SessionStore::open(dir.path()).unwrap());
        bridge.push_update("s1", json!({"sessionUpdate": "tool_call", "toolCallId": 1}));
        bridge.release("s1");
        let (first, second) = (Arc::new(Mutex::new(())), Arc::new(Mutex::new(())));
        let set = |lock: &Arc<Mutex<()>>| {
            let mut inner = bridge.inner.lock().unwrap();
            inner.loading.insert("s1".to_string(), lock.clone());
        };
        let waits_for = |lock: &Arc<Mutex<()>>| {
            let start = std::time::Instant::now();
            while Arc::strong_count(lock) < 3 {
                assert!(start.elapsed().as_secs() < 10, "nobody waits for it");
                std::thread::yield_now();
            }
        };
        std::thread::scope(|scope| {
            let (first_read, second_read) = (first.lock().unwrap(), second.lock().unwrap());
            set(&first);
            let client = scope.spawn(|| bridge.transcript("s1").len());
            waits_for(&first);
            set(&second);
            drop(first_read);
            // Here it would have read beside the second one, and either could
            // have taken the other's end for a deleted session.
            waits_for(&second);
            assert!(!client.is_finished());
            drop(second_read);
            assert_eq!(client.join().unwrap(), 1);
        });
        assert!(bridge.inner.lock().unwrap().loading.is_empty());
    }

    /// The lock every session's updates take is free while a transcript is
    /// read, and a session deleted meanwhile leaves nothing in memory.
    #[test]
    fn a_transcript_loads_beside_other_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::SessionStore::open(dir.path()).unwrap();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.set_store(store.clone());
        bridge.push_update("s1", json!({"sessionUpdate": "plan"}));
        std::thread::scope(|scope| {
            // The read waits for the database, which this thread keeps.
            let database = store.lock();
            let load = scope.spawn(|| bridge.transcript("s1").len());
            while bridge.inner.lock().unwrap().loading.is_empty() {
                std::thread::yield_now();
            }
            // Time to get to the read. Under the lock it would never end.
            std::thread::sleep(Duration::from_millis(50));
            bridge.clear("s1");
            drop(database);
            assert_eq!(load.join().unwrap(), 0);
        });
        let inner = bridge.inner.lock().unwrap();
        assert!(inner.history.is_empty() && inner.loaded.is_empty());
    }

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

    fn stored_bridge() -> (tempfile::TempDir, crate::store::SessionStore, AcpBridge) {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::SessionStore::open(dir.path()).unwrap();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.set_store(store.clone());
        (dir, store, bridge)
    }

    fn says(text: &str) -> Value {
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
    }

    fn thinks(text: &str) -> Value {
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": text}})
    }

    fn text_of(update: &Value) -> &str {
        update["content"]["text"].as_str().unwrap_or_default()
    }

    /// The kind and text of every row stored for `s1`.
    fn rows(store: &crate::store::SessionStore) -> Vec<(String, String)> {
        store
            .session_updates("s1")
            .unwrap()
            .iter()
            .map(|(_, update)| {
                let kind = update["sessionUpdate"].as_str().unwrap_or_default();
                (kind.to_string(), text_of(update).to_string())
            })
            .collect()
    }

    fn texts(store: &crate::store::SessionStore) -> Vec<String> {
        rows(store).into_iter().map(|(_, text)| text).collect()
    }

    #[test]
    fn a_turns_text_is_stored_in_few_rows_around_its_other_updates() {
        let (_dir, store, bridge) = stored_bridge();
        bridge.begin_turn("s1", "t1");
        let mut failed = says("boom");
        failed["_meta"] = json!({ ERROR_META_KEY: true });
        let mut with_id = says("own id");
        with_id["messageId"] = json!("m1");
        for update in [
            json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "go"}}),
            thinks("let "),
            thinks("me see"),
            says("I will "),
            says("look."),
            json!({"sessionUpdate": "tool_call", "toolCallId": "1", "status": "completed"}),
            says("It "),
            says("is "),
            failed.clone(),
            failed,
            with_id.clone(),
            with_id,
            says("done"),
        ] {
            bridge.push_update("s1", update);
        }
        bridge.end_turn("s1", "end_turn");
        bridge.begin_turn("s1", "t2");
        bridge.push_update("s1", says("next turn"));
        bridge.end_turn("s1", "cancelled");

        let message = "agent_message_chunk";
        let expected = [
            ("user_message_chunk", "go"),
            ("agent_thought_chunk", "let me see"),
            (message, "I will look."),
            ("tool_call", ""),
            (message, "It is "),
            (message, "boom"),
            (message, "boom"),
            (message, "own id"),
            (message, "own id"),
            (message, "done"),
            (message, "next turn"),
        ]
        .map(|(kind, text)| (kind.to_string(), text.to_string()));
        assert_eq!(rows(&store), expected);
        let stored = store.session_updates("s1").unwrap();
        assert_eq!(stored[5].1["_meta"], json!({"error": true, "turnId": "t1"}));
        assert_eq!(update_turn_id(&stored[9].1), Some("t1"));
        assert_eq!(update_turn_id(&stored[10].1), Some("t2"));
    }

    #[test]
    fn a_merged_row_ends_at_the_length_mem_reads() {
        let (_dir, store, bridge) = stored_bridge();
        bridge.begin_turn("s1", "t1");
        // One, one and two UTF-16 units; two, three and four UTF-8 bytes.
        let chunks: Vec<String> = ["\u{e9}", "\u{20ac}", "\u{1f600}"]
            .iter()
            .cycle()
            .take(400)
            .map(|text| text.to_string())
            .collect();
        for chunk in &chunks {
            bridge.push_update("s1", says(chunk));
        }
        let long = "\u{1f600}".repeat(150);
        bridge.push_update("s1", says(&long));
        bridge.push_update("s1", says("tail"));
        bridge.end_turn("s1", "end_turn");

        let mut stored = texts(&store);
        assert_eq!(stored.pop().unwrap(), "tail");
        assert_eq!(stored.pop().unwrap(), long, "one long chunk stays whole");
        assert_eq!(stored.concat(), chunks.concat());
        let units: Vec<usize> = stored
            .iter()
            .map(|text| text.encode_utf16().count())
            .collect();
        assert_eq!(units, [200, 200, 133]);
    }

    #[test]
    fn a_client_attaching_mid_turn_sees_every_character_once() {
        let (_dir, store, bridge) = stored_bridge();
        bridge.begin_turn("s1", "t1");
        let sent: Vec<String> = (0..800).map(|n| format!("{n} ")).collect();
        let whole = sent.concat();
        let started = Instant::now();
        std::thread::scope(|scope| {
            let clients: Vec<_> = (0..4)
                .map(|client| {
                    let bridge = bridge.clone();
                    let whole = &whole;
                    scope.spawn(move || {
                        // Attach again and again; forget the transcript now
                        // and then, so the store is read mid-turn.
                        loop {
                            let (mut live, before) = bridge.subscribe_with_snapshot("s1");
                            let mut seen: String = before
                                .iter()
                                .map(|update| text_of(&update.update))
                                .collect();
                            let at_start = seen.len();
                            if client == 0 {
                                bridge.release("s1");
                            }
                            while seen.len() < whole.len() {
                                match live.try_recv() {
                                    Ok(update) => seen.push_str(text_of(&update)),
                                    Err(broadcast::error::TryRecvError::Empty) => {
                                        assert!(started.elapsed() < Duration::from_secs(20));
                                        std::thread::yield_now()
                                    }
                                    Err(err) => panic!("{err}"),
                                }
                                assert!(whole.starts_with(&seen), "{seen}");
                                if client == 0 && seen.len() > at_start {
                                    break;
                                }
                            }
                            if seen.len() == whole.len() {
                                return;
                            }
                        }
                    })
                })
                .collect();
            for text in &sent {
                bridge.push_update("s1", says(text));
            }
            for client in clients {
                client.join().unwrap();
            }
        });
        bridge.end_turn("s1", "end_turn");
        assert_eq!(texts(&store).concat(), whole);
    }

    /// Follow from `seen` on, as a client does that has so many rows.
    fn follow_from(
        bridge: &AcpBridge,
        seen: &mut Vec<Value>,
    ) -> (broadcast::Receiver<Numbered>, u64) {
        let (rows, total) = bridge.follow("s1").unwrap();
        let after = seen.len() as u64;
        for (position, update) in bridge.updates_between("s1", after, total).unwrap() {
            seen.push(update);
            assert_eq!(position, seen.len() as u64);
        }
        (rows, total)
    }

    #[test]
    fn a_follower_gets_rows_where_others_get_chunks() {
        let (_dir, store, bridge) = stored_bridge();
        bridge.begin_turn("s1", "t1");
        bridge.push_update("s1", says("before "));
        let mut seen = Vec::new();
        let (mut rows, total) = follow_from(&bridge, &mut seen);
        assert_eq!((total, texts(&store)), (1, vec!["before ".to_string()]));
        let mut live = bridge.subscribe("s1");
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "1", "status": "completed"});
        let mut with_id = says("own id");
        with_id["messageId"] = json!("m1");
        for update in [
            says("one "),
            says("two"),
            call,
            with_id.clone(),
            with_id,
            says("last"),
        ] {
            bridge.push_update("s1", update);
        }
        bridge.end_turn("s1", "end_turn");

        let mut chunks = Vec::new();
        while let Ok(update) = live.try_recv() {
            chunks.push(text_of(&update).to_string());
        }
        assert_eq!(chunks, ["one ", "two", "", "own id", "own id", "last", ""]);
        let mut numbered = Vec::new();
        while let Ok(row) = rows.try_recv() {
            let end = turn_event("s1", &row.update).is_some();
            numbered.push((row.position, text_of(&row.update).to_string(), end));
        }
        let expected = [
            (Some(2), "one two", false),
            (Some(3), "", false),
            (Some(4), "own id", false),
            (Some(5), "own id", false),
            (Some(6), "last", false),
            // The end, behind the last row.
            (Some(6), "", true),
        ]
        .map(|(position, text, end)| (position, text.to_string(), end));
        assert_eq!(numbered, expected);
    }

    #[test]
    fn a_follower_that_reconnects_mid_turn_sees_every_character_once() {
        let (_dir, store, bridge) = stored_bridge();
        bridge.begin_turn("s1", "t1");
        let whole: String = (0..4000).map(|n| format!("{n} ")).collect();
        let started = Instant::now();
        std::thread::scope(|scope| {
            for client in 0..4 {
                let (bridge, whole) = (bridge.clone(), &whole);
                scope.spawn(move || {
                    let mut seen = Vec::new();
                    loop {
                        let (mut rows, _) = follow_from(&bridge, &mut seen);
                        // The end may have been said while nobody listened. Asked
                        // only now: one that comes later is in `rows`.
                        if bridge.active_turn("s1").is_none() {
                            follow_from(&bridge, &mut seen);
                            let text: String = seen.iter().map(text_of).collect();
                            assert_eq!(&text, whole);
                            return;
                        }
                        let mut heard = 0;
                        // Some come back after every row or two.
                        while client == 0 || heard < client {
                            let row = match rows.try_recv() {
                                Ok(row) => row,
                                Err(broadcast::error::TryRecvError::Empty) => {
                                    assert!(started.elapsed() < Duration::from_secs(20));
                                    std::thread::yield_now();
                                    continue;
                                }
                                Err(err) => panic!("{err}"),
                            };
                            if turn_event("s1", &row.update).is_some() {
                                let text: String = seen.iter().map(text_of).collect();
                                assert_eq!(&text, whole);
                                return;
                            }
                            seen.push(row.update);
                            assert_eq!(row.position, Some(seen.len() as u64));
                            heard += 1;
                        }
                    }
                });
            }
            for n in 0..4000 {
                bridge.push_update("s1", says(&format!("{n} ")));
            }
            bridge.end_turn("s1", "end_turn");
        });
        assert_eq!(texts(&store).concat(), whole);
    }

    #[test]
    fn a_session_deleted_during_a_turn_gets_no_row_later() {
        let (_dir, store, bridge) = stored_bridge();
        bridge.begin_turn("s1", "t1");
        bridge.push_update("s1", says("half an ans"));
        bridge.clear("s1");
        store.delete("s1").unwrap();
        bridge.flush("s1");
        bridge.end_turn("s1", "cancelled");
        bridge.close();
        assert!(rows(&store).is_empty());
    }

    #[test]
    fn a_closing_runtime_stores_waiting_text_and_waits_no_more() {
        let (_dir, store, bridge) = stored_bridge();
        bridge.begin_turn("s1", "t1");
        bridge.push_update("s1", says("before"));
        assert!(rows(&store).is_empty());
        bridge.close();
        assert_eq!(texts(&store), ["before"]);
        bridge.push_update("s1", says("after"));
        assert_eq!(texts(&store), ["before", "after"]);
    }

    #[tokio::test]
    async fn text_waits_for_more_only_so_long() {
        let (_dir, store, bridge) = stored_bridge();
        bridge.begin_turn("s1", "t1");
        bridge.push_update("s1", says("then silence"));
        assert!(rows(&store).is_empty());
        tokio::time::timeout(TEXT_ROW_WAIT * 10, async {
            while rows(&store).is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the text is stored while the turn is silent");
        assert_eq!(texts(&store), ["then silence"]);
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
            author: None,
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
    fn a_streamed_turn_that_fails_adds_only_the_error() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs.clone());
        let update = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}});
        bridge.push_update("s1", update.clone());
        complete_session_turn(
            &bridge,
            "s1",
            "boom",
            Some(std::slice::from_ref(&update)),
            true,
            true,
        );
        let stored = logs.backlog("s1", Some(LogStream::Session));
        assert_eq!(stored.len(), 2);
        let history = bridge.transcript("s1");
        let last = &history.last().unwrap().update;
        assert_eq!(last["content"]["text"], json!("boom"));
        assert_eq!(last["_meta"][ERROR_META_KEY], json!(true));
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

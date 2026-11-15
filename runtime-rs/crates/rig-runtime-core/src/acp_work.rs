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
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::oneshot;

use crate::log::runtime_log;
use crate::version::runtime_version;

pub const DEFAULT_HANDSHAKE_TIMEOUT_MS: u64 = 30_000;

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

struct UpdateSlot {
    updates: Vec<Value>,
    on_update: Option<UpdateCallback>,
}

struct Inner {
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    updates: Mutex<Option<UpdateSlot>>,
    permission_ids: Mutex<HashSet<u64>>,
    session_id: Mutex<String>,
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

    async fn request(&self, method: &str, params: Value) -> (u64, oneshot::Receiver<Value>) {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .expect("acp pending")
            .insert(id, tx);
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
        timeout: u64,
    ) -> Result<Option<String>, RigError> {
        let (_id, rx) = self
            .request(
                "session/load",
                json!({"sessionId": previous, "cwd": guest_workdir, "mcpServers": []}),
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
        Ok(Some(id))
    }

    /// Send a prompt and collect updates until the agent ends the turn.
    pub async fn prompt(
        &self,
        message: &str,
        on_update: Option<UpdateCallback>,
        timeout_ms: Option<u64>,
    ) -> AcpWorkResult {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        // `streamed_updates` may only be true if a callback actually consumes
        // the updates live; otherwise the caller must record them at turn end.
        let streamed = on_update.is_some();
        *self.inner.updates.lock().expect("acp updates") = Some(UpdateSlot {
            updates: Vec::new(),
            on_update,
        });
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .expect("acp pending")
            .insert(id, tx);
        let session_id = self.session_id();
        self.write_line(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {"sessionId": session_id, "prompt": [{"type": "text", "text": message}]}
        }))
        .await;

        let response = match timeout_ms {
            None => rx.await.ok(),
            Some(timeout_ms) => {
                match tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await {
                    Ok(Ok(value)) => Some(value),
                    Ok(Err(_)) => None,
                    Err(_) => {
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
                        return AcpWorkResult::failed("acp work timeout", updates, streamed);
                    }
                }
            }
        };

        let updates = self.take_updates();
        self.inner.pending.lock().expect("acp pending").remove(&id);
        self.inner
            .permission_ids
            .lock()
            .expect("acp permissions")
            .clear();

        let Some(response) = response else {
            return AcpWorkResult::failed("ACP peer closed", updates, streamed);
        };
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
pub async fn connect_acp_work(
    stdin: ChildStdin,
    stdout: ChildStdout,
    handshake_timeout_ms: Option<u64>,
    guest_workdir: &str,
    resume: Option<&str>,
) -> Result<AcpWorkClient, RigError> {
    let inner = Arc::new(Inner {
        stdin: tokio::sync::Mutex::new(Some(stdin)),
        pending: Mutex::new(HashMap::new()),
        updates: Mutex::new(None),
        permission_ids: Mutex::new(HashSet::new()),
        session_id: Mutex::new(String::new()),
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

    let can_load = initialize["result"]["agentCapabilities"]["loadSession"]
        .as_bool()
        .unwrap_or(false);
    let resumed = match resume.map(str::trim).filter(|id| !id.is_empty()) {
        Some(previous) if can_load => client
            .load_session(previous, guest_workdir, timeout)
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
    if let Some(previous) = resumed {
        *client.inner.session_id.lock().expect("acp session id") = previous;
        return Ok(client);
    }

    let (_id, rx) = client
        .request(
            "session/new",
            json!({"cwd": guest_workdir, "mcpServers": []}),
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
    Ok(client)
}

fn spawn_reader(inner: Arc<Inner>, stdout: ChildStdout) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(message) = serde_json::from_str::<Value>(&line) {
                dispatch(&inner, message).await;
            }
        }
        let mut pending = inner.pending.lock().expect("acp pending");
        pending.clear();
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
        if let Some(tx) = inner.pending.lock().expect("acp pending").remove(&id) {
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
        let client = connect_acp_work(stdin, stdout, Some(5_000), "/home/agent/workdir", resume)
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

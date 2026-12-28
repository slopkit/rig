//! Session services that are told about the session's turns.
//!
//! A service with `turns` in `services.json` gets one JSON object per line on
//! its standard input: when a turn starts, what is known of each tool call, and
//! when the turn ended. The ids are the ones the updates carry, so what the
//! service does with them can be matched with the transcript.
//!
//! ```text
//! {"event":"turnStarted","turnId":"…"}
//! {"event":"toolCall","turnId":"…","toolCallId":"…","status":"completed","kind":"edit","diffs":[…]}
//! {"event":"turnEnded","turnId":"…","stopReason":"end_turn"}
//! ```
//!
//! The service answers the last one with `{"settled":"<turnId>"}` on its
//! standard output, and may take until `settleMs`: so long the runtime holds the
//! end of the turn back. Nothing else waits for the service, and nothing it does
//! fails a turn. Every other line it writes goes to the session's log.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::acp::normalize_tool_update;
use crate::log::runtime_log;
use crate::session_logs::{LogAppend, LogCategory, ProcessChannel, SessionLogStore};

/// Lines a service may be behind. One that reads nothing is given up instead of
/// filling the runtime's memory.
const BEHIND: usize = 4096;
/// The text of one tool call's diffs that is passed on. With more, the service
/// learns of the call without them.
const DIFF_BYTES: usize = 4 * 1024 * 1024;
/// The longest line a service may write.
const LINE_BYTES: u64 = 64 * 1024;

/// `turns` of a service in `services.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnWatch {
    /// How long the end of a turn waits for the service.
    pub settle_ms: u64,
}

struct Watcher {
    name: String,
    /// `None` once the service was given up. Dropping it closes its input.
    lines: Mutex<Option<mpsc::Sender<String>>>,
    /// The turn it settled last. Closed when the service ended.
    settled: watch::Receiver<String>,
    settle: Duration,
}

impl Watcher {
    /// False when the service does not hear this any more.
    fn tell(&self, session_id: &str, line: &str) -> bool {
        let mut lines = self.lines.lock().expect("turn watcher");
        let Some(sender) = lines.as_ref() else {
            return false;
        };
        match sender.try_send(line.to_string()) {
            Ok(()) => true,
            Err(err) => {
                // It must not miss one call and go on with the next: it would
                // take the changes of one for those of the other.
                *lines = None;
                if matches!(err, mpsc::error::TrySendError::Full(_)) {
                    runtime_log(format!(
                        "session {session_id} service {} reads too slowly; it hears of no more turns",
                        self.name
                    ));
                }
                false
            }
        }
    }
}

type Watchers = HashMap<String, Vec<Arc<Watcher>>>;

fn watchers() -> &'static Mutex<Watchers> {
    static WATCHERS: OnceLock<Mutex<Watchers>> = OnceLock::new();
    WATCHERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn of(session_id: &str) -> Vec<Arc<Watcher>> {
    let all = watchers().lock().expect("turn watchers");
    all.get(session_id).cloned().unwrap_or_default()
}

/// Tell the service behind `input` about the session's turns from now on.
pub(crate) fn register<I, O>(
    session_id: &str,
    name: &str,
    turns: &TurnWatch,
    input: I,
    output: O,
    logs: SessionLogStore,
) where
    I: AsyncWrite + Unpin + Send + 'static,
    O: AsyncRead + Unpin + Send + 'static,
{
    let (lines, mut waiting) = mpsc::channel::<String>(BEHIND);
    let (settled, settled_rx) = watch::channel(String::new());
    let mut input = input;
    tokio::spawn(async move {
        while let Some(line) = waiting.recv().await {
            if input.write_all(line.as_bytes()).await.is_err() || input.flush().await.is_err() {
                break;
            }
        }
        let _ = input.shutdown().await;
    });
    let id = session_id.to_string();
    tokio::spawn(async move {
        let mut output = BufReader::new(output);
        let mut line = Vec::new();
        loop {
            line.clear();
            match (&mut output)
                .take(LINE_BYTES)
                .read_until(b'\n', &mut line)
                .await
            {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let said = serde_json::from_slice::<Value>(&line).unwrap_or_default();
            if let Some(turn_id) = said.get("settled").and_then(Value::as_str) {
                let _ = settled.send(turn_id.to_string());
                continue;
            }
            let text = String::from_utf8_lossy(&line).into_owned();
            let (logs, id) = (logs.clone(), id.clone());
            // Off the async workers, as every service's output (see
            // `session_services::spawn_pump`).
            let _ = tokio::task::spawn_blocking(move || {
                logs.append(
                    &id,
                    LogAppend::process(ProcessChannel::Stdout, text).category(LogCategory::Service),
                );
            })
            .await;
        }
    });
    let watcher = Arc::new(Watcher {
        name: name.to_string(),
        lines: Mutex::new(Some(lines)),
        settled: settled_rx,
        settle: Duration::from_millis(turns.settle_ms),
    });
    let mut all = watchers().lock().expect("turn watchers");
    all.entry(session_id.to_string()).or_default().push(watcher);
}

/// The session's services stopped.
pub(crate) fn unregister(session_id: &str) {
    watchers().lock().expect("turn watchers").remove(session_id);
}

fn line(event: &Value) -> String {
    format!("{event}\n")
}

/// A turn starts. Call it before the harness gets the prompt.
pub(crate) fn turn_started(session_id: &str, turn_id: &str) {
    let text = line(&json!({"event": "turnStarted", "turnId": turn_id}));
    for watcher in of(session_id) {
        watcher.tell(session_id, &text);
    }
}

/// The harness said something about a tool call. Other updates are not passed on.
pub(crate) fn update(session_id: &str, turn_id: &str, update: &Value) {
    if !matches!(
        update["sessionUpdate"].as_str(),
        Some("tool_call" | "tool_call_update")
    ) {
        return;
    }
    let all = of(session_id);
    if all.is_empty() {
        return;
    }
    let Some(event) = tool_call(turn_id, update) else {
        return;
    };
    let text = line(&event);
    for watcher in all {
        watcher.tell(session_id, &text);
    }
}

/// The turn is over. Returns when every service settled it, ended, or took
/// longer than it may.
pub(crate) async fn turn_ended(session_id: &str, turn_id: &str, stop_reason: &str) {
    let all = of(session_id);
    if all.is_empty() {
        return;
    }
    let text = line(&json!({"event": "turnEnded", "turnId": turn_id, "stopReason": stop_reason}));
    let since = Instant::now();
    let told: Vec<_> = all
        .into_iter()
        .filter(|watcher| watcher.tell(session_id, &text))
        .collect();
    for watcher in told {
        let mut settled = watcher.settled.clone();
        // One deadline each, counted from the same moment, so that two slow
        // services do not add up.
        let done = settled.wait_for(|settled| settled == turn_id);
        if tokio::time::timeout_at(since + watcher.settle, done)
            .await
            .is_err()
        {
            runtime_log(format!(
                "session {session_id} service {} did not settle turn {turn_id} in {} ms",
                watcher.name,
                watcher.settle.as_millis()
            ));
        }
    }
}

/// What a service learns of a tool call: which one it is, where it stands and
/// which files it names. Its input and output stay out, they can be large and
/// hold anything. `None` for an update that only has more output.
fn tool_call(turn_id: &str, update: &Value) -> Option<Value> {
    let id = update["toolCallId"].as_str()?;
    let update = normalize_tool_update(update.clone());
    let mut event = Map::new();
    for key in ["status", "kind", "name", "locations"] {
        if let Some(value) = update.get(key).filter(|value| !value.is_null()) {
            event.insert(key.to_string(), value.clone());
        }
    }
    let diffs: Vec<Value> = update["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "diff")
        .map(|part| {
            json!({"path": part["path"], "oldText": part["oldText"], "newText": part["newText"]})
        })
        .collect();
    let bytes: usize = diffs
        .iter()
        .flat_map(|diff| [&diff["oldText"], &diff["newText"]])
        .filter_map(Value::as_str)
        .map(str::len)
        .sum();
    if !diffs.is_empty() && bytes <= DIFF_BYTES {
        event.insert("diffs".to_string(), Value::Array(diffs));
    }
    if event.is_empty() {
        return None;
    }
    event.insert("event".to_string(), json!("toolCall"));
    event.insert("turnId".to_string(), json!(turn_id));
    event.insert("toolCallId".to_string(), json!(id));
    Some(Value::Object(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, split, DuplexStream, Lines, ReadHalf, WriteHalf};

    struct Service {
        hears: Lines<BufReader<ReadHalf<DuplexStream>>>,
        says: WriteHalf<DuplexStream>,
    }

    fn service(session_id: &str, settle_ms: u64) -> Service {
        let (ours, theirs) = duplex(64 * 1024);
        let (output, input) = split(ours);
        register(
            session_id,
            "watch",
            &TurnWatch { settle_ms },
            input,
            output,
            SessionLogStore::new(1024),
        );
        let (hears, says) = split(theirs);
        Service {
            hears: BufReader::new(hears).lines(),
            says,
        }
    }

    impl Service {
        async fn next(&mut self) -> Value {
            let line = self.hears.next_line().await.unwrap().unwrap();
            serde_json::from_str(&line).unwrap()
        }
    }

    #[test]
    fn a_service_learns_what_a_call_did_to_files_and_no_more() {
        let event = tool_call(
            "t1",
            &json!({
                "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed",
                "kind": "edit", "rawInput": {"key": "secret"}, "rawOutput": "secret",
                "content": [
                    {"type": "content", "content": {"type": "text", "text": "secret"}},
                    {"type": "diff", "path": "/w/a", "oldText": null, "newText": "x\n"}
                ]
            }),
        )
        .unwrap();
        assert_eq!(
            event,
            json!({
                "event": "toolCall", "turnId": "t1", "toolCallId": "c1", "status": "completed",
                "kind": "edit", "name": "edit",
                "diffs": [{"path": "/w/a", "oldText": null, "newText": "x\n"}]
            })
        );
        // A command that prints for an hour is not worth a line each time.
        let more_output = json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "c1",
            "content": [{"type": "content", "content": {"type": "text", "text": "more"}}]
        });
        assert_eq!(tool_call("t1", &more_output), None);
    }

    #[tokio::test]
    async fn the_end_of_a_turn_waits_until_the_service_settled() {
        let id = "watch-settles";
        let mut service = service(id, 60_000);
        turn_started(id, "t1");
        update(
            id,
            "t1",
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "status": "pending"}),
        );
        update(id, "t1", &json!({"sessionUpdate": "agent_message_chunk"}));
        let end = tokio::spawn(turn_ended(id, "t1", "end_turn"));
        assert_eq!(service.next().await["event"], "turnStarted");
        assert_eq!(service.next().await["toolCallId"], "c1");
        assert_eq!(
            service.next().await,
            json!({"event": "turnEnded", "turnId": "t1", "stopReason": "end_turn"})
        );
        // Another turn's answer, and a line for the log, are not this one's.
        service
            .says
            .write_all(b"looked twice\n{\"settled\":\"t0\"}\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!end.is_finished());
        service
            .says
            .write_all(b"{\"settled\":\"t1\"}\n")
            .await
            .unwrap();
        end.await.unwrap();
        unregister(id);
    }

    #[tokio::test]
    async fn a_service_that_hangs_or_ended_does_not_hold_a_turn() {
        let id = "watch-hangs";
        let hangs = service(id, 100);
        let since = Instant::now();
        turn_ended(id, "t1", "end_turn").await;
        assert!(since.elapsed() >= Duration::from_millis(100));
        assert!(since.elapsed() < Duration::from_secs(5));
        unregister(id);
        drop(hangs);

        let id = "watch-ended";
        drop(service(id, 60_000));
        tokio::time::timeout(Duration::from_secs(5), turn_ended(id, "t1", "end_turn"))
            .await
            .expect("a service that ended settles nothing");
        unregister(id);
    }

    #[tokio::test]
    async fn a_service_that_reads_nothing_is_given_up() {
        let id = "watch-full";
        let _service = service(id, 60_000);
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c".repeat(200), "status": "pending"});
        for _ in 0..BEHIND + 1000 {
            update(id, "t1", &call);
        }
        assert!(of(id)[0].lines.lock().unwrap().is_none());
        // And then a turn does not wait for it.
        tokio::time::timeout(Duration::from_secs(5), turn_ended(id, "t1", "end_turn"))
            .await
            .unwrap();
        unregister(id);
    }
}

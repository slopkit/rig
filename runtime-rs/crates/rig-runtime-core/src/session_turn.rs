//! Session turn: FIFO one harness run per session, bracketed by ACP updates.
//! Ported from `runtime/src/session-turn.ts`.

use std::sync::Arc;

use serde_json::Value;

use crate::acp::{begin_session_turn, complete_session_turn, AcpBridge};
use crate::acp_work::UpdateCallback;
use crate::harness_runner::{enqueue_session_work, HarnessRunResult};
use rig_core::session_wire::SessionWork;

use crate::session::SessionRecord;

/// Build a callback that records a harness update into the ACP bridge.
///
/// The bridge fans each update out to the session log store (the transcript
/// WebSocket) and any live subscribers, so wiring this as `on_update` streams
/// the transcript while the agent works instead of buffering it until the turn
/// ends.
pub fn bridge_update_callback(bridge: &AcpBridge, session_id: &str) -> UpdateCallback {
    let bridge = bridge.clone();
    let session_id = session_id.to_string();
    Arc::new(move |update: &Value| {
        bridge.push_update(&session_id, update.clone());
    })
}

/// Fill an empty error output with the agent exit description.
pub fn fill_empty_error_output(result: HarnessRunResult) -> HarnessRunResult {
    if result.stop_reason != "error" || !result.output.trim().is_empty() {
        return result;
    }
    HarnessRunResult {
        output: format_agent_exit(result.code),
        ..result
    }
}

fn format_agent_exit(code: i32) -> String {
    format!("agent process exited with status code {code}")
}

/// Enqueue a turn: run `work` through the per-session FIFO, bracketed by ACP
/// updates. `run` performs the actual harness work and receives the callback it
/// must hand to the harness so updates stream into the bridge as they arrive.
///
/// `turn_id`, when set, is stamped into `_meta.turnId` on every update the turn
/// produces and on the caller's eventual prompt response.
pub async fn enqueue_session_turn<F, Fut>(
    session: &SessionRecord,
    work: Option<&SessionWork>,
    bridge: &AcpBridge,
    turn_id: Option<&str>,
    run: F,
) -> HarnessRunResult
where
    F: FnOnce(UpdateCallback) -> Fut,
    Fut: std::future::Future<Output = HarnessRunResult>,
{
    enqueue_session_turn_recording(session, work, bridge, turn_id, true, run).await
}

/// [`enqueue_session_turn`], recording the prompt only when `record_prompt`:
/// a re-delivered turn whose first run already recorded it passes `false`, so
/// the transcript holds the prompt once.
pub async fn enqueue_session_turn_recording<F, Fut>(
    session: &SessionRecord,
    work: Option<&SessionWork>,
    bridge: &AcpBridge,
    turn_id: Option<&str>,
    record_prompt: bool,
    run: F,
) -> HarnessRunResult
where
    F: FnOnce(UpdateCallback) -> Fut,
    Fut: std::future::Future<Output = HarnessRunResult>,
{
    let session_id = session.id.clone();
    let prompt = work.and_then(|w| w.prompt.clone()).unwrap_or_default();
    let bridge = bridge.clone();
    let turn_id = turn_id.map(str::to_string);
    enqueue_session_work(&session_id, || {
        let bridge = bridge.clone();
        let session_id = session_id.clone();
        let turn_id = turn_id.clone();
        async move {
            bridge.set_active_turn(&session_id, turn_id.as_deref());
            if record_prompt {
                begin_session_turn(&bridge, &session_id, &prompt);
            }
            let on_update = bridge_update_callback(&bridge, &session_id);
            let result = fill_empty_error_output(run(on_update).await);
            complete_session_turn(
                &bridge,
                &session_id,
                &result.output,
                result.updates.as_deref(),
                result.streamed_updates,
                result.stop_reason == "error",
            );
            bridge.clear_active_turn(&session_id);
            result
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::update_turn_id;
    use crate::harness_runner::{deliver_http_work, HarnessRunResult, WorkTimeouts};
    use rig_core::session_wire::SessionWork;

    use crate::session::SessionRecord;
    use crate::session_logs::{LogStream, SessionLogStore};
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    /// One NDJSON work service on a std thread: it answers a single POST,
    /// streams every update it was given, holds `hold_ms` before the last one,
    /// then closes. Returns the port it bound.
    fn stub_ndjson_service(updates: Vec<String>, hold_ms: u64) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub service");
        let port = listener.local_addr().expect("stub address").port();
        std::thread::spawn(move || {
            let Ok((mut socket, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 4096];
            if socket.read(&mut request).is_err() {
                return;
            }
            // Chunked framing, so the client never has to guess the body end.
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\ntransfer-encoding: chunked\r\n\r\n";
            let _ = socket.write_all(head.as_bytes());
            let last = updates.len().saturating_sub(1);
            for (index, update) in updates.iter().enumerate() {
                if index == last && hold_ms > 0 {
                    std::thread::sleep(Duration::from_millis(hold_ms));
                }
                // `read_ndjson_work` splits on `\n` and keeps the unfinished
                // tail, so a record only gets classified once the body ends it.
                // Chunk framing strips its own CRLF, so the newline is ours.
                let body = format!("{update}\n");
                let size = format!("{:x}\r\n", body.len());
                let _ = socket.write_all(size.as_bytes());
                let _ = socket.write_all(body.as_bytes());
                let _ = socket.write_all(b"\r\n");
                let _ = socket.flush();
            }
            let _ = socket.write_all(b"0\r\n\r\n");
            let _ = socket.flush();
        });
        port
    }

    /// The frame the stub work service streamed, skipping the turn's own user
    /// chunk.
    async fn next_live_frame(rx: &mut tokio::sync::broadcast::Receiver<Value>) -> Value {
        loop {
            let update = rx.recv().await.expect("a live frame");
            if update["content"]["text"] == json!("live") {
                return update;
            }
        }
    }

    #[tokio::test]
    async fn live_frame_reaches_the_subscriber_before_the_turn_settles() {
        let port = stub_ndjson_service(
            vec![
                json!({
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "live"}
                    }
                })
                .to_string(),
                json!({"ok": true, "stopReason": "end_turn", "output": "settled"}).to_string(),
            ],
            500,
        );
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        let session = SessionRecord::new(
            "s-live".into(),
            None,
            "deepwriter".into(),
            "nix".into(),
            "t".into(),
        );
        let mut rx = bridge.subscribe("s-live");
        let mut turn = {
            let bridge = bridge.clone();
            let session = session.clone();
            let url = format!("http://127.0.0.1:{port}/v1/prompt");
            tokio::spawn(async move {
                let work = SessionWork {
                    prompt: Some("hi".into()),
                    context: None,
                };
                enqueue_session_turn(
                    &session,
                    Some(&work),
                    &bridge,
                    Some("t1"),
                    move |on_update| {
                        let url = url.clone();
                        async move {
                            // The 5s budgets keep a broken stub from hanging CI
                            // instead of failing it.
                            deliver_http_work(
                                &url,
                                json!({"prompt": "hi"}),
                                Some(on_update),
                                None,
                                Some(WorkTimeouts {
                                    start_ms: 5_000,
                                    idle_ms: 5_000,
                                }),
                            )
                            .await
                        }
                    },
                )
                .await
            })
        };

        // The user chunk is recorded first; wait for the frame the stub streamed
        // while the settlement is still 500ms away. Racing the two makes the
        // order the assertion, instead of a wall-clock total.
        let frame = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::select! {
                // Poll the frame first: with both branches ready the default
                // random order would turn the assertion into a coin flip.
                biased;
                update = next_live_frame(&mut rx) => update,
                result = &mut turn => {
                    panic!("the turn settled before the streamed frame arrived: {result:?}")
                }
            }
        })
        .await
        .expect("the streamed frame reaches the subscriber before the turn settles");
        assert!(
            !turn.is_finished(),
            "the turn must still be running when the frame arrives"
        );
        assert_eq!(frame["_meta"]["turnId"], json!("t1"));

        let result = turn.await.expect("turn task");
        assert_eq!(result.stop_reason, "end_turn");
        let recorded = bridge
            .transcript("s-live")
            .iter()
            .filter(|update| update.update["content"]["text"] == json!("live"))
            .count();
        assert_eq!(recorded, 1, "the streamed frame is recorded exactly once");
    }

    #[test]
    fn bridge_callback_records_updates_immediately() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs.clone());
        let callback = bridge_update_callback(&bridge, "s1");
        callback(&json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "hi"}
        }));
        assert_eq!(logs.backlog("s1", Some(LogStream::Session)).len(), 1);
    }

    #[tokio::test]
    async fn concurrent_turns_run_fifo_and_stamp_their_own_turn() {
        let logs = SessionLogStore::new(1024);
        let bridge = AcpBridge::new(logs);
        let session = SessionRecord::new("s1".into(), None, "a".into(), "nix".into(), "t".into());

        let order = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let enqueue = |turn: &'static str, delay_ms: u64| {
            let bridge = bridge.clone();
            let session = session.clone();
            let order = order.clone();
            async move {
                let work = SessionWork {
                    prompt: Some(turn.to_string()),
                    context: None,
                };
                enqueue_session_turn(
                    &session,
                    Some(&work),
                    &bridge,
                    Some(turn),
                    |on_update| async move {
                        order.lock().expect("order").push(turn.to_string());
                        on_update(&json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": turn}
                        }));
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        HarnessRunResult {
                            code: 0,
                            stop_reason: "end_turn".into(),
                            output: turn.to_string(),
                            ..Default::default()
                        }
                    },
                )
                .await
            }
        };

        let (first, second) = tokio::join!(enqueue("t1", 50), enqueue("t2", 0));
        assert_eq!(first.stop_reason, "end_turn");
        assert_eq!(second.stop_reason, "end_turn");
        assert_eq!(
            *order.lock().expect("order"),
            vec!["t1".to_string(), "t2".to_string()]
        );

        let history = bridge.transcript("s1");
        let turn_of = |text: &str| {
            history
                .iter()
                .find(|u| u.update["content"]["text"] == json!(text))
                .and_then(|u| update_turn_id(&u.update).map(str::to_string))
        };
        assert_eq!(turn_of("t1").as_deref(), Some("t1"));
        assert_eq!(turn_of("t2").as_deref(), Some("t2"));
        // No turn is left marked active once both settle.
        assert!(bridge.active_turn("s1").is_none());
    }
}

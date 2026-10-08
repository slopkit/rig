//! Session turn: FIFO one harness run per session, bracketed by ACP updates.
//! Ported from `runtime/src/session-turn.ts`.

use std::sync::Arc;

use serde_json::Value;

use crate::acp::{begin_session_turn, complete_session_turn, AcpBridge};
use crate::acp_work::UpdateCallback;
use crate::harness_runner::{enqueue_session_work, HarnessRunResult};
use crate::session::{SessionRecord, SessionWork};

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
pub async fn enqueue_session_turn<F, Fut>(
    session: &SessionRecord,
    work: Option<&SessionWork>,
    bridge: &AcpBridge,
    run: F,
) -> HarnessRunResult
where
    F: FnOnce(UpdateCallback) -> Fut,
    Fut: std::future::Future<Output = HarnessRunResult>,
{
    let session_id = session.id.clone();
    let prompt = work.and_then(|w| w.prompt.clone()).unwrap_or_default();
    let bridge = bridge.clone();
    enqueue_session_work(&session_id, || {
        let bridge = bridge.clone();
        let session_id = session_id.clone();
        async move {
            begin_session_turn(&bridge, &session_id, &prompt);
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
            result
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_logs::{LogStream, SessionLogStore};
    use serde_json::json;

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
}

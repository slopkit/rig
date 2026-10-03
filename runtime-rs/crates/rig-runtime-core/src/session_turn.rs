//! Session turn: FIFO one harness run per session, bracketed by ACP updates.
//! Ported from `runtime/src/session-turn.ts`.

use crate::acp::{begin_session_turn, complete_session_turn, AcpBridge};
use crate::harness_runner::{enqueue_session_work, HarnessRunResult};
use crate::session::{SessionRecord, SessionWork};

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
/// updates. `run` performs the actual harness work.
pub async fn enqueue_session_turn<F, Fut>(
    session: &SessionRecord,
    work: Option<&SessionWork>,
    bridge: &AcpBridge,
    run: F,
) -> HarnessRunResult
where
    F: FnOnce() -> Fut,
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
            let result = fill_empty_error_output(run().await);
            complete_session_turn(
                &bridge,
                &session_id,
                &result.output,
                result.updates.as_deref(),
                result.streamed_updates,
            );
            result
        }
    })
    .await
}

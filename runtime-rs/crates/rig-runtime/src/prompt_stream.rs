//! `POST /v1/sessions/{id}/prompt` — run one turn and stream it as NDJSON.
//!
//! This is the terminal's path: `rig run` and `rig session prompt` read one
//! line per update while the agent works, then one final line. Editors keep
//! ACP over `/v1/acp`.
//!
//! ```text
//! {"update": <ACP session update>}        // zero or more, live
//! {"result": {"stopReason": "end_turn", "turnId": "…"}}
//! {"error": {"message": "…", "turnId": "…"}}   // instead of result
//! ```
//!
//! Closing the response cancels the turn, the same as ACP `session/cancel`.
//! `author` in the body says who wrote the prompt (`{id, name}`).

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rig_core::session_wire::PromptAuthor;
use rig_runtime_core::acp::update_turn_id;
use rig_runtime_core::session::SessionStatus;
use rig_runtime_core::sessions::SessionRegistry;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};

use crate::AppState;

#[derive(Debug, Deserialize)]
pub(crate) struct PromptBody {
    pub prompt: String,
    #[serde(default)]
    pub author: Option<PromptAuthor>,
}

pub(crate) async fn prompt_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PromptBody>,
) -> Response {
    let session = match state.registry.resolve(&id) {
        Ok(Some(session)) => session,
        Ok(None) => {
            return (StatusCode::NOT_FOUND, format!("session '{id}' not found\n")).into_response()
        }
        Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")).into_response(),
    };
    if !accepts_prompt(session.status) {
        return (
            StatusCode::CONFLICT,
            format!(
                "session {} is {} — resume it first (rig run resumes it for you)\n",
                session.name.as_deref().unwrap_or(&session.id),
                session.status.as_str()
            ),
        )
            .into_response();
    }
    let (tx, rx) = mpsc::channel::<Bytes>(256);
    tokio::spawn(run_turn(
        state.registry.clone(),
        session,
        body.prompt,
        body.author,
        tx,
    ));
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|line| (Ok::<_, Infallible>(line), rx))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .expect("prompt stream response")
}

/// A `creating` session is accepted: the turn waits for the create to settle.
fn accepts_prompt(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Creating
            | SessionStatus::Running
            | SessionStatus::Idle
            | SessionStatus::Archived
    )
}

fn line(value: Value) -> Bytes {
    let mut bytes = serde_json::to_vec(&value).expect("json line");
    bytes.push(b'\n');
    Bytes::from(bytes)
}

async fn run_turn(
    registry: Arc<SessionRegistry>,
    session: rig_runtime_core::session::SessionRecord,
    prompt: String,
    author: Option<PromptAuthor>,
    tx: mpsc::Sender<Bytes>,
) {
    let session_id = session.id.clone();
    let bridge = registry.bridge().clone();
    let turn_id = uuid::Uuid::new_v4().to_string();
    // Subscribe before the turn is admitted so no update is missed.
    let mut updates = bridge.subscribe(&session_id);
    let mut updates_open = true;
    let forward = |update: Value| {
        (update_turn_id(&update) == Some(turn_id.as_str()))
            .then(|| line(json!({ "update": update })))
    };

    let mut turn =
        Box::pin(registry.run_turn_and_wait_with_turn(session, prompt, author, Some(&turn_id)));
    let result = loop {
        tokio::select! {
            result = &mut turn => break Some(result),
            _ = tx.closed() => break None,
            maybe = updates.recv(), if updates_open => match maybe {
                Ok(update) => {
                    if let Some(bytes) = forward(update) {
                        if tx.send(bytes).await.is_err() {
                            break None;
                        }
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => updates_open = false,
            },
        }
    };

    let Some(result) = result else {
        // The client went away: cancel like ACP `session/cancel`. A turn that
        // runs ends itself; one that waits in the queue never starts.
        if bridge.cancel_turn(&session_id, &turn_id) {
            turn.await;
        }
        return;
    };
    drop(turn);
    while updates_open {
        match updates.try_recv() {
            Ok(update) => {
                if let Some(bytes) = forward(update) {
                    let _ = tx.send(bytes).await;
                }
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => updates_open = false,
        }
    }
    let _ = bridge.drain_updates(&session_id);
    let last = if result.stop_reason == "error" {
        json!({ "error": { "message": result.output, "turnId": turn_id } })
    } else {
        json!({ "result": { "stopReason": result.stop_reason, "turnId": turn_id } })
    };
    let _ = tx.send(line(last)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::router;
    use crate::test_support::{call, post, seed_session, test_state};
    use tower::ServiceExt;

    #[test]
    fn only_live_sessions_take_a_prompt() {
        assert!(accepts_prompt(SessionStatus::Idle));
        assert!(accepts_prompt(SessionStatus::Creating));
        assert!(!accepts_prompt(SessionStatus::Stopped));
        assert!(!accepts_prompt(SessionStatus::Suspended));
        assert!(!accepts_prompt(SessionStatus::Failed));
        assert!(!accepts_prompt(SessionStatus::Recycled));
    }

    #[test]
    fn each_line_is_one_json_object() {
        let bytes = line(json!({"result": {"stopReason": "end_turn"}}));
        assert_eq!(&bytes[..], b"{\"result\":{\"stopReason\":\"end_turn\"}}\n");
    }

    #[tokio::test]
    async fn the_prompt_stream_refuses_unknown_and_stopped_sessions() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/sessions/nope/prompt",
                Some("global-token"),
                r#"{"prompt":"hi"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let id = seed_session(&state);
        let store = rig_runtime_core::store::SessionStore::open(dir.path()).expect("store");
        let mut record = store.get(&id).expect("get").expect("record");
        record.status = SessionStatus::Stopped;
        store.upsert(&record).expect("upsert");
        let response = router(state.clone())
            .oneshot(post(
                &format!("/v1/sessions/{id}/prompt"),
                Some("global-token"),
                r#"{"prompt":"hi"}"#,
            ))
            .await
            .expect("router");
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("resume it first"));

        let (status, _) = call(
            state,
            post(
                &format!("/v1/sessions/{id}/prompt"),
                None,
                r#"{"prompt":"hi"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

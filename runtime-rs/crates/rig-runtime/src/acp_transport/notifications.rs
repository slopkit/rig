//! ACP notifications and turns: transcript replay, update ordering, the turn
//! registry, cancellation and runtime notification metadata.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::v1::{
    AgentNotification, ExtNotification, Meta, PromptResponse, SessionId, SessionNotification,
    SessionUpdate, StopReason,
};
use agent_client_protocol::{Client, ConnectionTo, RequestCancellation, Responder};
use rig_runtime_core::acp::{turn_event, update_turn_id, AcpUpdate, TurnEvent};
use rig_runtime_core::harness_runner::HarnessRunResult;
use rig_runtime_core::session::SessionRecord;
use rig_runtime_core::session_context::{read_session_context, redact_secrets};
use rig_runtime_core::session_git;
use rig_runtime_core::sessions::SessionRegistry;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use super::internal_error;

/// What a client sees, once, when it loads a session that was recycled.
const EXPIRED_NOTICE: &str = "The previous session expired. This thread continues in a fresh \
     session; earlier tool state is gone, the files are unchanged.";

/// The one agent message that tells the client its session started over.
pub(super) fn expired_notice(session_id: &SessionId) -> Option<SessionNotification> {
    notification_for(
        session_id,
        &json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": EXPIRED_NOTICE },
        }),
    )
}

/// One registered turn: the session it belongs to, and its cancel signal.
type TurnEntry = (String, watch::Sender<bool>);

/// Live cancel signals for prompt turns, keyed by turn id.
#[derive(Clone, Default)]
pub(super) struct TurnRegistry {
    /// Turn id → [`TurnEntry`].
    inner: Arc<Mutex<HashMap<String, TurnEntry>>>,
}

impl TurnRegistry {
    fn register(&self, session_id: &str, turn_id: &str) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        self.inner
            .lock()
            .expect("turn registry")
            .insert(turn_id.to_string(), (session_id.to_string(), tx));
        rx
    }

    pub(super) fn cancel(&self, turn_id: &str) -> bool {
        self.inner
            .lock()
            .expect("turn registry")
            .get(turn_id)
            .map(|(_, tx)| tx.send(true).is_ok())
            .unwrap_or(false)
    }

    /// `session/cancel` means "stop what I asked for", including a prompt that
    /// is still queued behind the running turn. The queued turn sees the signal
    /// while it waits for the per-session lock and settles as cancelled without
    /// running.
    pub(super) fn cancel_session(&self, session_id: &str) -> bool {
        let inner = self.inner.lock().expect("turn registry");
        let mut cancelled = false;
        for (session, tx) in inner.values() {
            if session == session_id && tx.send(true).is_ok() {
                cancelled = true;
            }
        }
        cancelled
    }

    fn clear(&self, turn_id: &str) {
        self.inner.lock().expect("turn registry").remove(turn_id);
    }
}

/// Map stored transcript updates onto the `session/update` notifications a
/// fresh `session/load` replays.
///
/// Stored order is kept, an update that will not parse as a `SessionUpdate` is
/// skipped, and the stored `_meta.turnId` is merged onto the notification (the
/// update itself already carries it, because `push_update` stamped it while the
/// turn ran).
pub(super) fn transcript_notifications(
    session_id: &SessionId,
    updates: &[AcpUpdate],
) -> Vec<SessionNotification> {
    updates
        .iter()
        .filter_map(|update| notification_for(session_id, &update.update))
        .collect()
}

/// One stored or live update as the notification a client receives, keeping the
/// `_meta.turnId` the turn stamped on it.
pub(super) fn notification_for(
    session_id: &SessionId,
    update: &Value,
) -> Option<SessionNotification> {
    let typed = serde_json::from_value::<SessionUpdate>(update.clone()).ok()?;
    let mut notification = SessionNotification::new(session_id.clone(), typed);
    if let Some(turn_id) = update_turn_id(update) {
        notification = notification.meta(turn_meta(turn_id));
    }
    Some(notification)
}

/// The sessions a connection follows, each with the way to wait for its relay
/// and the generation of its git state ([`next_git_generation`]).
pub(super) type LiveSessions = Arc<Mutex<HashMap<String, (RelayBarrier, u64)>>>;

/// Make every read of the session's git state that still runs stale. `None`
/// when the connection does not follow the session. A number is never used
/// twice, so a session closed and loaded again takes nothing from before.
fn next_git_generation(live: &LiveSessions, session_id: &str) -> Option<u64> {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let mut live = live.lock().expect("acp live sessions");
    let (_, generation) = live.get_mut(session_id)?;
    *generation = LAST.fetch_add(1, Ordering::Relaxed) + 1;
    Some(*generation)
}

/// A relay forwards on its own task, so a turn's last updates could go out
/// behind the prompt's answer, where a client no longer expects them.
#[derive(Clone)]
pub(super) struct RelayBarrier(pub(super) mpsc::UnboundedSender<RelayRequest>);

/// What a connection asks of the relay it runs for one session.
pub(super) enum RelayRequest {
    /// Answer once every update pushed so far is out.
    CatchUp(oneshot::Sender<()>),
    /// The client closed the session: forward nothing more.
    End,
}

impl RelayBarrier {
    /// Wait until the relay sent every update pushed before this call, or ended.
    async fn caught_up(&self) {
        let (done, wait) = oneshot::channel();
        if self.0.send(RelayRequest::CatchUp(done)).is_ok() {
            let _ = wait.await;
        }
    }

    /// End the relay. A turn that still holds this barrier waits for nothing.
    pub(super) fn end(&self) {
        let _ = self.0.send(RelayRequest::End);
    }
}

/// Forward every update for one session to a connection that attached to it.
///
/// The prompt that is still running after a page reload sends its chunks to the
/// connection that started it. This relay is what lets the reloaded connection
/// see those chunks, and any later turn on the session, until it closes or the
/// client closes the session.
pub(super) async fn relay_session_updates(
    cx: ConnectionTo<Client>,
    session_id: SessionId,
    mut updates: broadcast::Receiver<Value>,
    mut barriers: mpsc::UnboundedReceiver<RelayRequest>,
) -> Result<(), agent_client_protocol::Error> {
    let send = |update: &Value| {
        if let Some(event) = turn_event(session_id.0.as_ref(), update) {
            send_ext(&cx, "_rig/turn", turn_event_json(&event));
            return Ok(());
        }
        match notification_for(&session_id, update) {
            Some(notification) => cx.send_notification(notification),
            None => Ok(()),
        }
    };
    loop {
        tokio::select! {
            _ = cx.incoming_closed() => break,
            received = updates.recv() => match received {
                Ok(update) => {
                    if send(&update).is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            Some(request) = barriers.recv() => {
                let RelayRequest::CatchUp(done) = request else {
                    break;
                };
                loop {
                    match updates.try_recv() {
                        Ok(update) => {
                            let _ = send(&update);
                        }
                        Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                        Err(_) => break,
                    }
                }
                let _ = done.send(());
            }
        }
    }
    Ok(())
}

/// A `_rig/turn` notification's parameters. `stopReason` is there once the
/// turn ended.
pub(super) fn turn_event_json(event: &TurnEvent) -> Value {
    json!({
        "sessionId": event.session_id,
        "turnId": event.turn_id,
        "state": if event.stop_reason.is_some() { "ended" } else { "running" },
        "stopReason": event.stop_reason,
    })
}

fn turn_meta(turn_id: &str) -> Meta {
    let mut meta = Meta::new();
    meta.insert("turnId".to_string(), Value::String(turn_id.to_string()));
    meta
}

fn stop_reason(name: &str) -> StopReason {
    match name {
        "cancelled" => StopReason::Cancelled,
        "refusal" => StopReason::Refusal,
        _ => StopReason::EndTurn,
    }
}

pub(super) fn send_ext(cx: &ConnectionTo<Client>, method: &str, params: Value) {
    if let Ok(raw) = serde_json::value::to_raw_value(&params) {
        let notification =
            AgentNotification::ExtNotification(ExtNotification::new(method, raw.into()));
        let _ = cx.send_notification(notification);
    }
}

/// Push the session context / git status / file diff as `_rig/*` extension
/// notifications so the chat's Context/Files/Git/Diff tabs update.
fn send_rig_notifications(cx: &ConnectionTo<Client>, session: &SessionRecord) {
    send_session_context(cx, session);
    read_git_state(session, |method, params| send_ext(cx, method, params));
}

pub(super) fn send_session_context(cx: &ConnectionTo<Client>, session: &SessionRecord) {
    let Some(fs) = session.fs.as_ref() else {
        return;
    };
    let home = std::path::Path::new(&fs.home_dir);
    let context = read_session_context(home);
    send_ext(
        cx,
        "_rig/session_context",
        json!({
            "sessionId": session.id,
            "agent": session.agent,
            "backend": session.backend,
            "status": session.status.as_str(),
            "workdir": fs.workdir_host_path,
            "base": fs.root_store_path,
            "context": redact_secrets(&context),
        }),
    );
}

/// Send the git status and file diff of a session this connection just loaded,
/// off the dispatch loop: git takes far longer than the rest of a load. They
/// are dropped when the client closed the session, loaded it again or saw a
/// turn end in the meantime.
pub(super) fn send_git_state_later(
    cx: &ConnectionTo<Client>,
    live_sessions: LiveSessions,
    session: SessionRecord,
) -> Result<(), agent_client_protocol::Error> {
    let session_id = session.id.clone();
    let Some(generation) = next_git_generation(&live_sessions, &session_id) else {
        return Ok(());
    };
    let client = cx.clone();
    cx.spawn(async move {
        let frames = tokio::task::spawn_blocking(move || {
            let mut frames = Vec::new();
            read_git_state(&session, |method, params| frames.push((method, params)));
            frames
        })
        .await
        .unwrap_or_default();
        let live = live_sessions.lock().expect("acp live sessions");
        if live
            .get(&session_id)
            .is_some_and(|(_, current)| *current == generation)
        {
            for (method, params) in frames {
                send_ext(&client, method, params);
            }
        }
        // An error here would end the connection.
        Ok(())
    })
}

/// Run git on the session's workdir and hand each notification to `send`.
fn read_git_state(session: &SessionRecord, mut send: impl FnMut(&'static str, Value)) {
    let Some(fs) = session.fs.as_ref() else {
        return;
    };
    // Git runs on the workdir by path; a home mapping's is the home's to
    // change, and the home shows its own status.
    if fs.is_home_mapped() {
        return;
    }
    let workdir = std::path::Path::new(&fs.workdir_host_path);
    let user = rig_runtime_core::session_ns::session_identity(fs)
        .ok()
        .flatten();
    if let Ok(status) = session_git::git_status(workdir, user) {
        send(
            "_rig/git_status",
            json!({"sessionId": session.id, "status": status}),
        );
    }
    if let Ok(diff) = session_git::git_diff(workdir, user, None) {
        send(
            "_rig/file_diff",
            json!({"sessionId": session.id, "diff": diff}),
        );
    }
}

/// Run one ACP prompt turn off the dispatch loop: stream its updates live,
/// honour `session/cancel` (abort the active turn) and `$/cancel_request` (drop
/// a queued prompt), then respond with `_meta.turnId`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_prompt_turn(
    registry: Arc<SessionRegistry>,
    cancels: TurnRegistry,
    cx: ConnectionTo<Client>,
    session: SessionRecord,
    client_session: SessionId,
    prompt: String,
    turn_id: String,
    responder: Responder<PromptResponse>,
    cancellation: RequestCancellation,
    live_sessions: LiveSessions,
) -> Result<(), agent_client_protocol::Error> {
    // The runtime keys turns, transcripts, and cancellations by the session's
    // id. Notifications carry whatever id the client speaks, which may be the
    // name it pinned.
    let session_id = session.id.clone();
    let bridge = registry.bridge().clone();
    // A connection that loaded this session already forwards every update
    // through its relay; sending here too would duplicate each chunk.
    let relay = live_sessions
        .lock()
        .expect("acp live sessions")
        .get(&session_id)
        .map(|(relay, _)| relay.clone());
    // Subscribe before the turn is admitted so no update is missed.
    let mut updates = bridge.subscribe(&session_id);
    // Drop any stale queued updates; this turn's arrive through the live
    // subscription above.
    let _ = bridge.drain_updates(&session_id);
    let mut cancel_rx = cancels.register(&session_id, &turn_id);
    let mut updates_open = true;
    let mut cancel_open = true;

    let notification_session = client_session;
    let send_update = |update: Value| {
        if relay.is_some() {
            return;
        }
        if update_turn_id(&update) != Some(turn_id.as_str()) {
            return;
        }
        if let Some(notification) = notification_for(&notification_session, &update) {
            let _ = cx.send_notification(notification);
        }
    };

    let mut turn = Box::pin(registry.run_turn_and_wait_with_turn(session, prompt, Some(&turn_id)));
    let mut cancelled = Box::pin(cancellation.cancelled());

    enum Outcome {
        Done(Box<HarnessRunResult>),
        Cancelled,
    }
    let outcome = loop {
        tokio::select! {
            result = &mut turn => break Outcome::Done(Box::new(result)),
            res = cancel_rx.changed(), if cancel_open => {
                match res {
                    Ok(()) => {
                        if *cancel_rx.borrow() {
                            break Outcome::Cancelled;
                        }
                    }
                    Err(_) => cancel_open = false,
                }
            }
            _ = &mut cancelled => break Outcome::Cancelled,
            maybe = updates.recv(), if updates_open => {
                match maybe {
                    Ok(update) => send_update(update),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => updates_open = false,
                }
            }
        }
    };

    // Dropping the turn future releases the per-session FIFO for the next
    // queued prompt.
    let was_active = bridge.active_turn(&session_id).as_deref() == Some(turn_id.as_str());
    drop(turn);
    cancels.clear(&turn_id);
    if matches!(outcome, Outcome::Cancelled) && was_active {
        rig_runtime_core::session_services::cancel_acp_work(&session_id);
        bridge.end_turn(&session_id, "cancelled");
    }

    // Drain updates that landed between the last select and the turn settling.
    while updates_open {
        match updates.try_recv() {
            Ok(update) => send_update(update),
            Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => updates_open = false,
        }
    }
    if let Some(relay) = &relay {
        relay.caught_up().await;
    }
    // Keep the queued-update buffer from growing across a session's turns.
    let _ = bridge.drain_updates(&session_id);

    if let Ok(Some(fresh)) = registry.get(&session_id) {
        next_git_generation(&live_sessions, &session_id);
        send_rig_notifications(&cx, &fresh);
    }

    match outcome {
        Outcome::Done(result) if result.stop_reason == "error" => {
            responder.respond_with_result(Err(internal_error(result.output)))
        }
        Outcome::Done(result) => responder
            .respond_with_result(Ok(
                PromptResponse::new(stop_reason(&result.stop_reason)).meta(turn_meta(&turn_id))
            )),
        Outcome::Cancelled => responder
            .respond_with_result(Ok(
                PromptResponse::new(StopReason::Cancelled).meta(turn_meta(&turn_id))
            )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp_transport::test_support::frame_text;
    use agent_client_protocol::{
        Agent, Channel, JsonRpcMessage, RawJsonRpcMessage, TransportFrame,
    };
    use futures_util::StreamExt as _;
    use rig_core::session_wire::SessionWork;
    use rig_runtime_core::acp::AcpBridge;
    use rig_runtime_core::session_logs::SessionLogStore;
    use rig_runtime_core::session_turn::enqueue_session_turn;
    use rig_runtime_core::store::SessionStore;
    use serde_json::json;

    /// Run two prompts through the real turn machinery, the way the prompt
    /// handler does, each one streaming its chunks as it produces them.
    async fn run_two_prompts(bridge: &AcpBridge) {
        let session = SessionRecord::new(
            "s1".into(),
            None,
            "deepwriter".into(),
            "nix".into(),
            "t".into(),
        );
        for (turn_id, prompt) in [("t1", "first"), ("t2", "second")] {
            let work = SessionWork {
                prompt: Some(prompt.to_string()),
                context: None,
            };
            enqueue_session_turn(
                &session,
                Some(&work),
                bridge,
                Some(turn_id),
                move |on_update| async move {
                    let thought = serde_json::json!({
                        "sessionUpdate": "agent_thought_chunk",
                        "content": {"type": "text", "text": format!("thinking {prompt}")},
                    });
                    let answer = serde_json::json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": format!("answer {prompt}")},
                    });
                    on_update(&thought);
                    on_update(&answer);
                    HarnessRunResult {
                        code: 0,
                        stop_reason: "end_turn".into(),
                        output: format!("answer {prompt}"),
                        updates: Some(vec![thought, answer]),
                        streamed_updates: true,
                        ..Default::default()
                    }
                },
            )
            .await;
        }
    }

    /// The notifications as they ride the wire: method + params, no internals.
    fn wire_frames(notifications: &[SessionNotification]) -> Vec<Value> {
        notifications
            .iter()
            .map(|notification| {
                let message = notification
                    .to_untyped_message()
                    .expect("a notification encodes as a JSON-RPC message");
                serde_json::to_value(message).expect("the message encodes as JSON")
            })
            .collect()
    }

    fn replayed_frames(bridge: &AcpBridge) -> Vec<Value> {
        wire_frames(&transcript_notifications(
            &SessionId::from("s1"),
            &bridge.transcript("s1"),
        ))
    }

    fn frame_stream(frame: &Value) -> Option<&str> {
        frame["params"]["update"]["sessionUpdate"].as_str()
    }

    fn frame_update_turn(frame: &Value) -> Option<&str> {
        frame["params"]["update"]["_meta"]["turnId"].as_str()
    }

    #[tokio::test]
    async fn load_replays_one_user_chunk_per_prompt_in_order() {
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        run_two_prompts(&bridge).await;

        let frames = replayed_frames(&bridge);
        for frame in &frames {
            assert_eq!(frame["method"].as_str(), Some("session/update"), "{frame}");
            assert_eq!(frame["params"]["sessionId"].as_str(), Some("s1"), "{frame}");
        }
        let updates: Vec<(&str, &str)> = frames
            .iter()
            .map(|frame| {
                (
                    frame_stream(frame).expect("a session update kind"),
                    frame_text(frame).expect("chunk text"),
                )
            })
            .collect();
        assert_eq!(
            updates,
            vec![
                ("user_message_chunk", "first"),
                ("agent_thought_chunk", "thinking first"),
                ("agent_message_chunk", "answer first"),
                ("user_message_chunk", "second"),
                ("agent_thought_chunk", "thinking second"),
                ("agent_message_chunk", "answer second"),
            ],
            "{frames:?}"
        );
        // Every frame of a turn carries that turn's id, on the notification
        // and on the update the element reads.
        let turns: Vec<Option<&str>> = frames.iter().map(frame_update_turn).collect();
        assert_eq!(
            turns,
            vec![
                Some("t1"),
                Some("t1"),
                Some("t1"),
                Some("t2"),
                Some("t2"),
                Some("t2")
            ]
        );
        for frame in &frames {
            assert_eq!(
                frame["params"]["_meta"]["turnId"], frame["params"]["update"]["_meta"]["turnId"],
                "{frame}"
            );
        }
    }

    #[tokio::test]
    async fn load_replays_the_same_sequence_from_the_store() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let store = SessionStore::open(dir.path()).expect("store");
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.set_store(store.clone());
        run_two_prompts(&bridge).await;
        let live = replayed_frames(&bridge);

        // A fresh bridge after a restart replays the transcript when a client
        // attaches, with no startup recovery loop feeding it.
        let restored = AcpBridge::new(SessionLogStore::new(1024));
        restored.set_store(store.clone());
        let replayed = replayed_frames(&restored);
        assert_eq!(replayed, live);
        assert_eq!(replayed.len(), 6, "{replayed:?}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_reloaded_connection_streams_the_running_turn() {
        let (transport, mut peer) = Channel::duplex();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.push_update(
            "s1",
            serde_json::json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "before"},
            }),
        );
        // What `session/load` does now: take the replay snapshot and the live
        // receiver together, then replay the snapshot to the client.
        let (updates, history) = bridge.subscribe_with_snapshot("s1");
        assert_eq!(history.len(), 1);

        let relay = tokio::spawn(Agent.builder().connect_with(transport, async move |cx| {
            let (_barrier, barriers) = mpsc::unbounded_channel();
            relay_session_updates(cx, SessionId::from("s1"), updates, barriers).await
        }));

        // The running turn keeps producing chunks after the reload.
        bridge.push_update(
            "s1",
            serde_json::json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "after"},
            }),
        );

        let frame = tokio::time::timeout(std::time::Duration::from_secs(1), peer.rx.next())
            .await
            .expect("a live frame")
            .expect("a transport frame");
        let TransportFrame::Single(RawJsonRpcMessage::Notification(notification)) = frame else {
            panic!("expected a session update notification, got {frame:?}");
        };
        assert_eq!(notification.method.as_ref(), "session/update");
        let params = notification
            .params
            .map(agent_client_protocol::RawJsonRpcParams::into_value)
            .unwrap_or(serde_json::Value::Null);
        assert_eq!(
            params["update"]["content"]["text"],
            serde_json::json!("after"),
            "the live update reaches the reloaded connection, and the snapshot is not replayed twice"
        );

        drop(peer);
        let _ = relay.await;
    }

    #[tokio::test]
    async fn a_relayed_turns_last_updates_go_out_before_its_answer() {
        let (transport, mut peer) = Channel::duplex();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        let updates = bridge.subscribe("s1");
        let chunk = |text: String| {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text},
            })
        };
        let connection = tokio::spawn(Agent.builder().connect_with(transport, async move |cx| {
            let (barrier, barriers) = mpsc::unbounded_channel();
            let barrier = RelayBarrier(barrier);
            let id = SessionId::from("s1");
            let relay = relay_session_updates(cx.clone(), id.clone(), updates, barriers);
            // What a turn does as it ends: its last updates, then the answer.
            let turn = async {
                for n in 0..3 {
                    bridge.push_update("s1", chunk(format!("update {n}")));
                }
                barrier.caught_up().await;
                let answer = notification_for(&id, &chunk("answer".into())).expect("an update");
                cx.send_notification(answer)
            };
            let (_, sent) = tokio::join!(relay, turn);
            sent
        }));

        let mut texts = Vec::new();
        while texts.len() < 4 {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(5), peer.rx.next())
                .await
                .expect("a frame in time")
                .expect("a transport frame");
            let TransportFrame::Single(message) = frame else {
                panic!("expected one message, got {frame:?}");
            };
            let message = serde_json::to_value(&message).expect("json");
            texts.push(frame_text(&message).expect("chunk text").to_string());
        }
        assert_eq!(texts, ["update 0", "update 1", "update 2", "answer"]);

        drop(peer);
        let _ = connection.await;

        // A relay that ended with its connection holds up no turn.
        let (barrier, barriers) = mpsc::unbounded_channel();
        drop(barriers);
        RelayBarrier(barrier).caught_up().await;
    }

    /// Loading a recycled session tells the client once, as an agent message
    /// on the id it asked for, that the thread continues in a fresh session.
    #[test]
    fn the_expired_notice_is_one_agent_message() {
        let requested = SessionId::from("thread-7".to_string());
        let notice = expired_notice(&requested).expect("the notice parses as a session update");
        let frame = serde_json::to_value(&notice).unwrap();
        assert_eq!(frame["sessionId"], json!("thread-7"));
        assert_eq!(
            frame["update"]["sessionUpdate"],
            json!("agent_message_chunk")
        );
        assert_eq!(
            frame["update"]["content"]["text"],
            json!(
                "The previous session expired. This thread continues in a fresh session; \
                 earlier tool state is gone, the files are unchanged."
            )
        );
    }

    #[tokio::test]
    async fn turn_registry_cancels_only_the_targeted_turn() {
        let registry = TurnRegistry::default();
        let mut first = registry.register("s1", "turn-1");
        let second = registry.register("s1", "turn-2");
        assert!(!*first.borrow());
        assert!(registry.cancel("turn-1"));
        first.changed().await.expect("changed");
        assert!(*first.borrow());
        // The other turn is untouched by a single-turn cancel.
        assert!(!*second.borrow());
        registry.clear("turn-1");
        assert!(!registry.cancel("turn-1"));
    }

    #[tokio::test]
    async fn a_session_cancel_reaches_a_queued_turn() {
        let registry = TurnRegistry::default();
        let mut first = registry.register("s1", "turn-1");
        let mut second = registry.register("s1", "turn-2");
        let other = registry.register("s2", "turn-3");

        assert!(registry.cancel_session("s1"));
        first.changed().await.expect("changed");
        second.changed().await.expect("changed");
        assert!(*first.borrow(), "the running turn stops");
        assert!(
            *second.borrow(),
            "a prompt still queued behind it stops too, instead of running after the editor moved on"
        );
        assert!(!*other.borrow(), "another session is untouched");
    }
}

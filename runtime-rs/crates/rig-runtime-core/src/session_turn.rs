//! Session turn: FIFO one harness run per session, bracketed by ACP updates.
//! Ported from `runtime/src/session-turn.ts`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;
use rig_core::core::time::now_rfc3339_millis;
use rig_core::session_wire::{PromptAuthor, SessionWork};
use serde_json::Value;

use crate::acp::{begin_session_turn, complete_session_turn, AcpBridge};
use crate::acp_work::UpdateCallback;
use crate::harness_runner::{
    enqueue_session_work, run_session_harness, HarnessRunResult, TurnDelivery, WorkProgress,
};
use crate::log::runtime_log;
use crate::session::{SessionRecord, SessionStatus};
use crate::sessions::SessionRegistry;
use crate::store::SessionStore;
use crate::turn_watch;
use rig_core::session_wire::PendingTurn;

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

/// [`bridge_update_callback`], telling the services that watch the turn first:
/// recording an update writes to the database.
fn watched_updates(bridge: &AcpBridge, session_id: &str, turn_id: &str) -> UpdateCallback {
    let record = bridge_update_callback(bridge, session_id);
    let (session_id, turn_id) = (session_id.to_string(), turn_id.to_string());
    Arc::new(move |update: &Value| {
        turn_watch::update(&session_id, &turn_id, update);
        record(update);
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
    enqueue_session_turn_recording(session, work, bridge, turn_id, true, true, run).await
}

/// [`enqueue_session_turn`], recording the prompt only when `record_prompt`:
/// a re-delivered turn whose first run already recorded it passes `false`, so
/// the transcript holds the prompt once. `buffer_updates` says whether the
/// caller hands the turn's updates out with [`AcpBridge::drain_updates`].
pub async fn enqueue_session_turn_recording<F, Fut>(
    session: &SessionRecord,
    work: Option<&SessionWork>,
    bridge: &AcpBridge,
    turn_id: Option<&str>,
    record_prompt: bool,
    buffer_updates: bool,
    run: F,
) -> HarnessRunResult
where
    F: FnOnce(UpdateCallback) -> Fut,
    Fut: std::future::Future<Output = HarnessRunResult>,
{
    let session_id = session.id.clone();
    let prompt = work.and_then(|w| w.prompt.clone()).unwrap_or_default();
    let author = work.and_then(|w| w.author.clone());
    let bridge = bridge.clone();
    // A turn nobody names (a create's initial work, a replay) still gets an id,
    // so a client that follows the session can tell its turns apart.
    let turn_id = match turn_id {
        Some(turn_id) => turn_id.to_string(),
        None => uuid::Uuid::new_v4().to_string(),
    };
    enqueue_session_work(&session_id, || {
        let bridge = bridge.clone();
        let session_id = session_id.clone();
        let turn_id = turn_id.clone();
        let author = author.clone();
        async move {
            let cancelled = bridge.begin_turn(&session_id, &turn_id);
            if !buffer_updates {
                bridge.stop_buffering(&session_id);
            }
            if record_prompt {
                begin_session_turn(&bridge, &session_id, &prompt, author.as_ref());
            }
            turn_watch::turn_started(&session_id, &turn_id);
            let on_update = watched_updates(&bridge, &session_id, &turn_id);
            let result = tokio::select! {
                result = run(on_update) => {
                    let result = fill_empty_error_output(result);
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
                // What it streamed is in the transcript already.
                _ = cancelled.notified() => {
                    crate::session_services::cancel_acp_work(&session_id);
                    HarnessRunResult {
                        stop_reason: "cancelled".to_string(),
                        streamed_updates: true,
                        ..Default::default()
                    }
                }
            };
            // The last tool call is over, and a service may still look at what it
            // did. Whoever acts on the end of the turn finds that done.
            turn_watch::turn_ended(&session_id, &turn_id, &result.stop_reason).await;
            bridge.end_turn(&session_id, &result.stop_reason);
            result
        }
    })
    .await
}

/// How long an inline turn waits for a session that is still `creating` to
/// settle before giving up. Kept below the agent chat's readiness timeout.
const CREATE_SETTLE_TIMEOUT_MS: u64 = 120_000;

impl SessionRegistry {
    /// Run one turn inline (FIFO) and return its result — used by the ACP
    /// `session/prompt` request, which must respond after the turn ends.
    pub async fn run_turn_and_wait(
        &self,
        session: SessionRecord,
        prompt: String,
    ) -> crate::harness_runner::HarnessRunResult {
        self.run_turn_and_wait_with_turn(session, prompt, None, None)
            .await
    }

    /// As [`Self::run_turn_and_wait`], but stamps `turn_id` into
    /// `_meta.turnId` on every update the turn emits, and says in the
    /// transcript who wrote the prompt.
    pub async fn run_turn_and_wait_with_turn(
        &self,
        session: SessionRecord,
        prompt: String,
        author: Option<PromptAuthor>,
        turn_id: Option<&str>,
    ) -> crate::harness_runner::HarnessRunResult {
        let work = SessionWork {
            prompt: Some(prompt),
            context: None,
            author,
        };
        if let Err(err) = self.refuse_when_draining(&session, "prompt") {
            return HarnessRunResult::failed(err.message, true);
        }
        let mut session = session;
        // `POST /v1/sessions` returns before the create finishes, so a prompt
        // can arrive while the session is still `creating` and has no
        // filesystem yet. Wait for it to settle; a failed create reports its
        // error rather than the misleading "has no filesystem".
        if session.status == SessionStatus::Creating {
            session = self
                .when_settled(&session.id, CREATE_SETTLE_TIMEOUT_MS)
                .await;
            match session.status {
                SessionStatus::Failed => {
                    return HarnessRunResult::failed(
                        session
                            .error
                            .clone()
                            .unwrap_or_else(|| "session creation failed".to_string()),
                        false,
                    );
                }
                SessionStatus::Creating => {
                    return HarnessRunResult::failed(
                        "session is still starting; try again in a moment",
                        true,
                    );
                }
                _ => {}
            }
        }
        if !self.ensure_session_runtime(&mut session).await {
            return HarnessRunResult::failed(format!("session '{}' not found", session.id), false);
        }
        // A create that failed before the session got a filesystem can never
        // run a turn. Report why the create failed; "has no filesystem" hides
        // the cause and reads like a runtime bug.
        if session.fs.is_none() && session.status == SessionStatus::Failed {
            return HarnessRunResult::failed(
                session
                    .error
                    .clone()
                    .unwrap_or_else(|| "session creation failed".to_string()),
                false,
            );
        }
        // Drain an orphaned in-flight turn first so the conversation keeps its
        // admitted order and the old outcome is recorded.
        let _ = self.resume_pending_turn(&session).await;
        let resumable = crate::harness_runner::session_work_is_resumable(&session);
        // The turn's id is its key, so a replay continues the same turn.
        let key = if resumable {
            turn_id.map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_string)
        } else {
            String::new()
        };
        if resumable {
            session.pending_turn = Some(PendingTurn {
                key: key.clone(),
                work: work.clone(),
                receipt: None,
                started: false,
                cursor: None,
                spent_usd: None,
            });
            let _ = self.db.upsert(&session);
        }
        run_and_settle(
            self.db.clone(),
            self.bridge.clone(),
            session,
            work,
            key,
            turn_id.map(str::to_string),
        )
        .await
    }

    /// Queue a turn. `Err` means the runtime is draining and refused it, so the
    /// caller must answer the sender with a retryable error instead of
    /// acknowledging work that will never run.
    pub async fn enqueue_turn(
        &self,
        mut record: SessionRecord,
        work: SessionWork,
    ) -> Result<(), RigError> {
        self.refuse_when_draining(&record, "turn")?;
        // Bring the service up if a redeploy/crash killed it, so the turn does
        // not POST to a dead loopback port.
        if !self.ensure_session_runtime(&mut record).await {
            // Deleted meanwhile; the drain below would find no session either.
            return Ok(());
        }
        // Drain-and-run in the background: replaying an orphaned turn can take
        // as long as a turn, and the trigger that delivered this work should
        // not wait on it.
        tokio::spawn(enqueue_with_drain(
            self.db.clone(),
            self.bridge.clone(),
            record.id.clone(),
            work,
        ));
        Ok(())
    }

    /// Replay a turn a restart interrupted, using its persisted idempotency
    /// key, so the work service attaches to the original submission instead of
    /// running a duplicate. No-op when nothing is pending.
    pub async fn resume_pending_turn(
        &self,
        record: &SessionRecord,
    ) -> Option<crate::harness_runner::HarnessRunResult> {
        // Read the persisted record: a recovery task may have already replayed
        // and cleared the turn since this in-memory copy was taken.
        let fresh = self.db.get(&record.id).ok().flatten()?;
        let pending = fresh.pending_turn.clone()?;
        Some(
            run_and_settle(
                self.db.clone(),
                self.bridge.clone(),
                fresh,
                pending.work,
                pending.key,
                None,
            )
            .await,
        )
    }
}

/// Drain an orphaned pending turn, then persist and run `work` as the new
/// pending turn. Re-reads the session from the store so it sees the latest
/// pending state even when the caller passed a stale copy.
async fn enqueue_with_drain(
    db: SessionStore,
    bridge: AcpBridge,
    session_id: String,
    work: SessionWork,
) {
    if let Ok(Some(fresh)) = db.get(&session_id) {
        if let Some(pending) = fresh.pending_turn.clone() {
            run_and_settle(
                db.clone(),
                bridge.clone(),
                fresh,
                pending.work,
                pending.key,
                None,
            )
            .await;
        }
    }
    let Ok(Some(mut fresh)) = db.get(&session_id) else {
        return;
    };
    // Only an HTTP work service can replay idempotently, so an ACP turn carries
    // no key and is never persisted as pending. ACP survives a restart by
    // resuming its conversation (see `acp-session.json`), not by re-delivery.
    let resumable = crate::harness_runner::session_work_is_resumable(&fresh);
    let key = if resumable {
        uuid::Uuid::new_v4().to_string()
    } else {
        String::new()
    };
    if resumable {
        fresh.pending_turn = Some(PendingTurn {
            key: key.clone(),
            work: work.clone(),
            receipt: None,
            started: false,
            cursor: None,
            spent_usd: None,
        });
        let _ = db.upsert(&fresh);
    }
    run_and_settle(db, bridge, fresh, work, key, None).await;
}

/// Run one work-service turn through the per-session FIFO, stream updates into
/// the ACP bridge, then settle: record analytics and clear the persisted
/// pending turn — unless the harness was interrupted, in which case it stays
/// pending for a replay on the next work delivery or restart.
pub(crate) async fn run_and_settle(
    db: SessionStore,
    bridge: AcpBridge,
    session: SessionRecord,
    work: SessionWork,
    key: String,
    turn_id: Option<String>,
) -> crate::harness_runner::HarnessRunResult {
    let started = std::time::Instant::now();
    // A re-delivery of an interrupted turn: its prompt is already in the
    // transcript when it started, `cursor` is how far its updates got, and
    // `spent_usd` what its model calls cost until the break.
    let resumed = session
        .pending_turn
        .as_ref()
        .filter(|pending| !key.is_empty() && pending.key == key);
    let record_prompt = !resumed.is_some_and(|pending| pending.started);
    let after = resumed.and_then(|pending| pending.cursor.clone());
    let spent_usd = resumed.and_then(|pending| pending.spent_usd);
    let turn_id = turn_id.or_else(|| Some(key.clone()).filter(|key| !key.is_empty()));
    let session_for_run = session.clone();
    let work_for_run = work.clone();
    let key_for_run = key.clone();
    let status_db = db.clone();
    let bridge_for_run = bridge.clone();
    let result = enqueue_session_turn_recording(
        &session,
        Some(&work),
        &bridge,
        turn_id.as_deref(),
        record_prompt,
        // A webhook, a create or a replay has nobody waiting for the updates,
        // and a streaming prompt reads them from its subscription.
        false,
        |on_update| async move {
            // Flip to `running` only once the FIFO admits this turn, and back to
            // `idle` when it finishes, so the web/API status reflects whether
            // the agent is actually working. Doing this inside the queued work
            // avoids a queued turn marking an idle session running while an
            // earlier turn is the one still executing.
            let _live = LiveTurn::begin(&status_db, &session_for_run.id);
            let turn = (!key_for_run.is_empty()).then(|| {
                update_pending_turn(&status_db, &session_for_run.id, &key_for_run, |pending| {
                    pending.started = true;
                });
                TurnDelivery {
                    progress: pending_progress_saver(
                        status_db.clone(),
                        bridge_for_run,
                        session_for_run.id.clone(),
                        key_for_run.clone(),
                    ),
                    key: key_for_run.clone(),
                    after,
                    spent_usd,
                }
            });
            let result =
                run_session_harness(&session_for_run, Some(&work_for_run), Some(on_update), turn)
                    .await
                    .unwrap_or_else(|err| HarnessRunResult::failed(err.message, true));
            result
        },
    )
    .await;
    if let Some(receipt) = result.receipt.clone() {
        update_pending_receipt(&db, &session.id, receipt);
    }
    // The throttled saves may lag; the turn's last cursor and cost are exact.
    if !key.is_empty() && (result.cursor.is_some() || result.cost_usd.is_some()) {
        update_pending_turn(&db, &session.id, &key, |pending| {
            if let Some(cursor) = result.cursor.clone() {
                pending.cursor = Some(cursor);
            }
            if let Some(cost) = result.cost_usd {
                pending.spent_usd = Some(cost);
            }
        });
    }
    if !key.is_empty() && !result.transient {
        clear_pending_turn(&db, &session.id);
    }
    let duration_ms = started.elapsed().as_millis() as i64;
    crate::analytics::record_turn(
        &session,
        crate::analytics::TurnStats {
            prompt_count: work.prompt.is_some() as i64,
            response_count: (!result.output.is_empty() || result.updates.is_some()) as i64,
            prompt_to_first_response_duration_ms: duration_ms.max(1),
            response_duration_ms: duration_ms.max(1),
            result: if result.stop_reason == "error" {
                rig_core::analytics::event::AnalyticsResult::Failure
            } else {
                rig_core::analytics::event::AnalyticsResult::Success
            },
        },
    );
    runtime_log(format!(
        "session {} turn done stop={} code={} transient={}",
        session.id, result.stop_reason, result.code, result.transient
    ));
    result
}

/// A session's status while a turn runs: `running` from the start, `idle` and
/// a fresh `last_active_at` when dropped. A cancelled turn is dropped halfway,
/// and a session it left `running` would never be parked.
struct LiveTurn {
    db: SessionStore,
    id: String,
}

impl LiveTurn {
    fn begin(db: &SessionStore, id: &str) -> Self {
        set_live_status(db, id, SessionStatus::Running);
        Self {
            db: db.clone(),
            id: id.to_string(),
        }
    }
}

impl Drop for LiveTurn {
    fn drop(&mut self) {
        set_live_status(&self.db, &self.id, SessionStatus::Idle);
        touch_last_active(&self.db, &self.id);
    }
}

/// Update a live session's status, ignoring sessions that have since left a
/// live state (stopped, failed, suspended) so a settling turn never resurrects
/// a session a client stopped.
fn set_live_status(db: &SessionStore, id: &str, status: SessionStatus) {
    if let Ok(Some(mut record)) = db.get(id) {
        let live = matches!(
            record.status,
            SessionStatus::Creating | SessionStatus::Running | SessionStatus::Idle
        );
        if live && record.status != status {
            record.status = status;
            let _ = db.upsert(&record);
        }
    }
}

fn clear_pending_turn(db: &SessionStore, id: &str) {
    if let Ok(Some(mut record)) = db.get(id) {
        record.pending_turn = None;
        let _ = db.upsert(&record);
    }
}

/// Change the pending turn `key` of session `id`, if it is still the pending one.
fn update_pending_turn(
    db: &SessionStore,
    id: &str,
    key: &str,
    change: impl FnOnce(&mut PendingTurn),
) {
    if let Ok(Some(mut record)) = db.get(id) {
        if let Some(pending) = record
            .pending_turn
            .as_mut()
            .filter(|pending| pending.key == key)
        {
            change(pending);
            let _ = db.upsert(&record);
        }
    }
}

/// How often a streaming turn saves its progress. Saving the session record for
/// every token would be most of the turn's writes, so a crash may repeat at
/// most this much of the turn.
const PENDING_PROGRESS_SAVE_INTERVAL: Duration = Duration::from_secs(1);

/// What a streaming turn reported and has not saved yet.
#[derive(Default)]
struct UnsavedProgress {
    last_saved: Option<Instant>,
    cursor: Option<Value>,
    cost_usd: Option<f64>,
}

/// Save the cursors and running costs a work service streams onto the pending
/// turn. Cursors are saved at most once per [`PENDING_PROGRESS_SAVE_INTERVAL`];
/// a cursor the clock holds back rides on the next save. A cost is saved at
/// once, with any held cursor: it comes once per model call, and a tool call
/// may keep the stream silent for up to an hour after it, so holding it back
/// would leave a restart seeding the run with less than it spent. The turn's
/// last values are saved exactly when it ends or breaks (see [`run_and_settle`]).
///
/// The text a cursor covers is stored before the cursor: a re-delivery resumes
/// after the cursor and never sends that text again.
fn pending_progress_saver(
    db: SessionStore,
    bridge: AcpBridge,
    id: String,
    key: String,
) -> WorkProgress {
    let unsaved = Arc::new(std::sync::Mutex::new(UnsavedProgress::default()));
    let save = Arc::new(move |report: &dyn Fn(&mut UnsavedProgress), now: bool| {
        let (cursor, cost_usd) = {
            let mut unsaved = unsaved.lock().expect("unsaved turn progress");
            report(&mut unsaved);
            if !now
                && unsaved
                    .last_saved
                    .is_some_and(|at| at.elapsed() < PENDING_PROGRESS_SAVE_INTERVAL)
            {
                return;
            }
            unsaved.last_saved = Some(Instant::now());
            (unsaved.cursor.take(), unsaved.cost_usd.take())
        };
        if cursor.is_some() {
            bridge.flush(&id);
        }
        update_pending_turn(&db, &id, &key, |pending| {
            if let Some(cursor) = cursor {
                pending.cursor = Some(cursor);
            }
            if let Some(cost_usd) = cost_usd {
                pending.spent_usd = Some(cost_usd);
            }
        });
    });
    let save_cost = save.clone();
    WorkProgress {
        on_cursor: Some(Arc::new(move |cursor: &Value| {
            save(&|unsaved| unsaved.cursor = Some(cursor.clone()), false)
        })),
        on_cost: Some(Arc::new(move |cost_usd: f64| {
            save_cost(&|unsaved| unsaved.cost_usd = Some(cost_usd), true)
        })),
    }
}

fn update_pending_receipt(db: &SessionStore, id: &str, receipt: Value) {
    if let Ok(Some(mut record)) = db.get(id) {
        if let Some(pending) = record.pending_turn.as_mut() {
            pending.receipt = Some(receipt);
            let _ = db.upsert(&record);
        }
    }
}

fn touch_last_active(db: &SessionStore, id: &str) {
    if let Ok(Some(mut record)) = db.get(id) {
        record.last_active_at = Some(now_rfc3339_millis());
        let _ = db.upsert(&record);
    }
}

#[cfg(test)]
mod registry_turn_tests {
    use super::*;
    use crate::test_support::*;
    /// A work service on a std thread that answers one POST per script, in
    /// order, with a chunked NDJSON body, and hands back each request body.
    fn scripted_work_service(
        scripts: Vec<Vec<serde_json::Value>>,
    ) -> (u16, std::sync::mpsc::Receiver<serde_json::Value>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind work service");
        let port = listener.local_addr().expect("work service address").port();
        let (bodies, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for frames in scripts {
                let Ok((mut socket, _)) = listener.accept() else {
                    return;
                };
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                let body = loop {
                    let Ok(read) = socket.read(&mut buffer) else {
                        return;
                    };
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if body.len() >= length {
                            break body.to_string();
                        }
                    }
                    if read == 0 {
                        return;
                    }
                };
                let _ = bodies.send(serde_json::from_str(&body).unwrap_or_default());
                let head = "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\ntransfer-encoding: chunked\r\n\r\n";
                let _ = socket.write_all(head.as_bytes());
                let settles = frames.last().is_some_and(|frame| frame.get("ok").is_some());
                for frame in frames {
                    let line = format!("{frame}\n");
                    let _ = socket.write_all(format!("{:x}\r\n", line.len()).as_bytes());
                    let _ = socket.write_all(line.as_bytes());
                    let _ = socket.write_all(b"\r\n");
                }
                // Without a settlement, no terminating chunk: the connection
                // reads as one that broke mid-turn.
                if settles {
                    let _ = socket.write_all(b"0\r\n\r\n");
                }
                let _ = socket.flush();
            }
        });
        (port, received)
    }

    /// A session whose work service is the HTTP service on `port`, with turn
    /// `turn-1` pending and not yet started.
    fn pending_http_session(
        dir: &tempfile::TempDir,
        registry: &SessionRegistry,
        port: u16,
    ) -> (String, SessionRecord, SessionWork) {
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("harness.json"), r#"{"mode": "service"}"#).unwrap();
        std::fs::write(
            home.join("services.json"),
            serde_json::json!({"services": {"flue": {
                "command": ["flue-agent-server"],
                "work": {"kind": "http", "url": format!("http://127.0.0.1:{port}/v1/prompt")}
            }}})
            .to_string(),
        )
        .unwrap();
        // The bridge is one per process and other tests swap its store, so
        // the session id is unique and its transcript is held in memory from
        // the start (`transcript` marks it loaded).
        let id = format!("s-resume-{}", uuid::Uuid::new_v4());
        assert!(registry.bridge().transcript(&id).is_empty());
        let mut session = running_session(registry, &id);
        session.fs = Some(
            serde_json::from_value(serde_json::json!({
                "homeDir": home.to_string_lossy(),
                "workdirHostPath": dir.path().to_string_lossy(),
                "rootStorePath": "/nix/store/none",
            }))
            .unwrap(),
        );
        let work = SessionWork {
            prompt: Some("do the thing".into()),
            context: None,
            author: None,
        };
        session.pending_turn = Some(PendingTurn {
            key: "turn-1".into(),
            work: work.clone(),
            receipt: None,
            started: false,
            cursor: None,
            spent_usd: None,
        });
        registry.db.upsert(&session).unwrap();
        (id, session, work)
    }

    #[tokio::test]
    async fn a_cost_is_saved_at_once_even_inside_the_cursor_interval() {
        let (dir, registry) = registry();
        let (id, _session, _work) = pending_http_session(&dir, &registry, 1);
        let progress = pending_progress_saver(
            registry.db.clone(),
            registry.bridge().clone(),
            id.clone(),
            "turn-1".into(),
        );
        let on_cursor = progress.on_cursor.unwrap();
        let on_cost = progress.on_cost.unwrap();
        on_cursor(&serde_json::json!({"batch": 1, "index": 0}));
        // Inside the interval: the cursor is held back, the cost is not.
        on_cursor(&serde_json::json!({"batch": 2, "index": 0}));
        on_cost(0.75);
        let pending = registry.db.get(&id).unwrap().unwrap().pending_turn.unwrap();
        assert_eq!(pending.spent_usd, Some(0.75));
        assert_eq!(
            pending.cursor,
            Some(serde_json::json!({"batch": 2, "index": 0})),
            "the held cursor rides on the cost's save"
        );
    }

    #[tokio::test]
    async fn a_redelivered_turn_resumes_after_what_the_transcript_already_holds() {
        let chunk = |n: u64| {
            serde_json::json!({
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": format!("part {n}")}},
                "cursor": {"batch": n, "index": 0}
            })
        };
        let receipt = serde_json::json!({"receipt": {"submissionId": "sub_ik_1"}});
        let (port, bodies) = scripted_work_service(vec![
            // The first delivery breaks after two updates and two priced calls.
            vec![
                receipt.clone(),
                chunk(1),
                serde_json::json!({"costUsd": 0.25}),
                chunk(2),
                serde_json::json!({"costUsd": 0.5}),
            ],
            // The re-delivery streams only what came after them, then settles.
            vec![
                receipt,
                chunk(3),
                serde_json::json!({"ok": true, "stopReason": "end_turn", "output": "done", "code": 0}),
            ],
        ]);

        let (dir, registry) = registry();
        let (id, session, work) = pending_http_session(&dir, &registry, port);

        let first = run_and_settle(
            registry.db.clone(),
            registry.bridge().clone(),
            session,
            work,
            "turn-1".into(),
            None,
        )
        .await;
        assert!(first.transient, "{}", first.output);
        let first_body = bodies.recv().unwrap();
        assert_eq!(first_body["idempotencyKey"], "turn-1");
        assert!(first_body.get("after").is_none(), "{first_body}");
        assert!(first_body.get("spentUsd").is_none(), "{first_body}");
        let pending = registry.db.get(&id).unwrap().unwrap().pending_turn.unwrap();
        assert!(pending.started);
        assert_eq!(
            pending.cursor,
            Some(serde_json::json!({"batch": 2, "index": 0}))
        );
        assert_eq!(pending.spent_usd, Some(0.5), "the last cost, saved exactly");

        let fresh = registry.db.get(&id).unwrap().unwrap();
        let second = registry.resume_pending_turn(&fresh).await.unwrap();
        assert_eq!(second.stop_reason, "end_turn", "{}", second.output);
        let second_body = bodies.recv().unwrap();
        assert_eq!(second_body["idempotencyKey"], "turn-1");
        assert_eq!(
            second_body["after"],
            serde_json::json!({"batch": 2, "index": 0})
        );
        assert_eq!(second_body["spentUsd"], serde_json::json!(0.5));
        assert!(registry
            .db
            .get(&id)
            .unwrap()
            .unwrap()
            .pending_turn
            .is_none());

        // The break itself stays in the transcript as an error chunk.
        let (errors, texts): (Vec<_>, Vec<_>) = registry
            .bridge()
            .transcript(&id)
            .into_iter()
            .partition(|update| update.update["_meta"][crate::acp::ERROR_META_KEY] == true);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let texts: Vec<String> = texts
            .into_iter()
            .filter_map(|update| {
                update.update["content"]["text"]
                    .as_str()
                    .map(str::to_string)
            })
            .collect();
        assert_eq!(
            texts,
            ["do the thing", "part 1", "part 2", "part 3"],
            "the prompt and every update are recorded once"
        );
    }

    #[tokio::test]
    async fn a_run_stopped_at_its_cost_limit_settles_and_is_not_replayed() {
        let (port, bodies) = scripted_work_service(vec![vec![
            serde_json::json!({"receipt": {"submissionId": "sub_ik_1"}}),
            serde_json::json!({"costUsd": 1.02}),
            serde_json::json!({
                "ok": false,
                "stopReason": "error",
                "output": "run cost limit reached: $1.02 spent of $1.00",
                "code": 1,
                "receipt": {"submissionId": "sub_ik_1"},
                "costUsd": 1.02
            }),
        ]]);
        let (dir, registry) = registry();
        let (id, session, work) = pending_http_session(&dir, &registry, port);
        let result = run_and_settle(
            registry.db.clone(),
            registry.bridge().clone(),
            session,
            work,
            "turn-1".into(),
            None,
        )
        .await;
        bodies.recv().unwrap();
        assert_eq!(result.stop_reason, "error");
        assert!(!result.transient);
        assert_eq!(result.cost_usd, Some(1.02));
        assert!(result.output.contains("run cost limit reached"));
        assert!(
            registry
                .db
                .get(&id)
                .unwrap()
                .unwrap()
                .pending_turn
                .is_none(),
            "a terminal answer clears the pending turn"
        );
        assert!(
            registry
                .bridge()
                .transcript(&id)
                .iter()
                .all(|update| update.update.get("costUsd").is_none()),
            "a cost record is never a transcript update"
        );
    }

    #[test]
    fn a_crash_never_leaves_a_cursor_ahead_of_the_text_it_covers() {
        let (dir, store) = store();
        let mut record = store.get("s1").unwrap().unwrap();
        record.pending_turn = Some(PendingTurn {
            key: "turn-1".into(),
            work: SessionWork::default(),
            receipt: None,
            started: true,
            cursor: None,
            spent_usd: None,
        });
        store.upsert(&record).unwrap();
        let bridge = AcpBridge::new(crate::session_logs::SessionLogStore::new(1024));
        bridge.set_store(store.clone());
        bridge.begin_turn("s1", "turn-1");
        let on_update = bridge_update_callback(&bridge, "s1");
        let progress =
            pending_progress_saver(store.clone(), bridge.clone(), "s1".into(), "turn-1".into());
        let on_cursor = progress.on_cursor.unwrap();
        let on_cost = progress.on_cost.unwrap();
        let parts = ["one ", "two ", "three ", "four "];
        let stream = |from: usize| {
            for (n, part) in parts.iter().enumerate().skip(from) {
                on_update(&serde_json::json!({
                    "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": part}
                }));
                on_cursor(&serde_json::json!(n));
            }
        };
        stream(0);

        // The process dies here: what the next one finds is what is on disk.
        let on_disk = SessionStore::open(dir.path()).unwrap();
        let text = |store: &SessionStore| -> String {
            store
                .session_updates("s1")
                .unwrap()
                .iter()
                .map(|(_, update)| update["content"]["text"].as_str().unwrap().to_string())
                .collect()
        };
        let pending = on_disk.get("s1").unwrap().unwrap().pending_turn.unwrap();
        let cursor = pending.cursor.expect("the first cursor is saved").as_u64();
        assert_eq!(cursor, Some(0), "later ones fall into the same second");
        assert_eq!(text(&on_disk), "one ");

        // The re-delivery streams what comes after the cursor. A cost saves the
        // cursor the clock held back, so the text up to it is stored too.
        bridge.clear("s1");
        bridge.begin_turn("s1", "turn-1");
        stream(1);
        on_cost(0.5);
        let pending = on_disk.get("s1").unwrap().unwrap().pending_turn.unwrap();
        assert_eq!(pending.cursor, Some(serde_json::json!(3)));
        assert_eq!(pending.spent_usd, Some(0.5));
        assert_eq!(text(&on_disk), parts.concat());
        bridge.end_turn("s1", "end_turn");
        assert_eq!(text(&on_disk), parts.concat());
    }

    #[tokio::test]
    async fn a_webhook_turn_buffers_nothing_and_a_prompt_behind_it_gets_its_full_answer() {
        let says = |text: &str| {
            serde_json::json!({
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}
            })
        };
        let settled =
            serde_json::json!({"ok": true, "stopReason": "end_turn", "output": "done", "code": 0});
        let (port, _bodies) = scripted_work_service(vec![
            vec![says("from the webhook"), settled.clone()],
            vec![says("from the webhook"), settled.clone()],
            vec![says("full "), says("answer"), settled],
        ]);
        let (dir, mut registry, fake) =
            fake_registry(Duration::from_secs(3600), "fake", Fake::default());
        registry.own_bridge();
        let bridge = registry.bridge().clone();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("harness.json"), r#"{"mode": "service"}"#).unwrap();
        std::fs::write(
            home.join("services.json"),
            serde_json::json!({"services": {"flue": {
                "command": ["flue-agent-server"],
                "work": {"kind": "http", "url": format!("http://127.0.0.1:{port}/v1/prompt")}
            }}})
            .to_string(),
        )
        .unwrap();
        let mut session = live_session(&registry, "fake", SessionStatus::Idle);
        session.fs = Some(
            serde_json::from_value(serde_json::json!({
                "homeDir": home.to_string_lossy(),
                "workdirHostPath": dir.path().to_string_lossy(),
                "rootStorePath": "/nix/store/none",
            }))
            .unwrap(),
        );
        registry.db.upsert(&session).unwrap();
        let webhook = SessionWork {
            prompt: Some("webhook".into()),
            context: None,
            author: None,
        };
        let mut turns = bridge.turn_events();

        fake.start.release.notify_one();
        registry
            .enqueue_turn(session.clone(), webhook.clone())
            .await
            .unwrap();
        assert_eq!(turns.recv().await.unwrap().stop_reason, None);
        let ended = turns.recv().await.unwrap();
        assert_eq!(ended.stop_reason.as_deref(), Some("end_turn"));
        assert!(bridge.drain_updates(&session.id).is_empty());

        fake.start.release.notify_one();
        registry
            .enqueue_turn(session.clone(), webhook)
            .await
            .unwrap();
        let running = turns.recv().await.unwrap();
        assert_eq!(bridge.active_turn(&session.id), Some(running.turn_id));
        // The way `POST /v1/sessions/:id/acp` runs a prompt.
        let request = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "session/prompt", "params": {"prompt": "hi"}
        });
        let response =
            crate::acp::handle_acp_request(&bridge, &session, &request, |prompt, context| {
                let (session, bridge) = (session.clone(), bridge.clone());
                async move {
                    let work = SessionWork {
                        prompt: Some(prompt),
                        context,
                        author: None,
                    };
                    enqueue_session_turn(&session, Some(&work), &bridge, None, |on_update| async {
                        run_session_harness(&session, Some(&work), Some(on_update), None)
                            .await
                            .unwrap()
                    })
                    .await
                }
            })
            .await;
        let texts: Vec<&str> = response["result"]["updates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|update| update["content"]["text"].as_str())
            .collect();
        assert_eq!(texts, ["hi", "full ", "answer"], "{response}");
    }

    #[tokio::test]
    async fn a_failed_create_reports_its_reason_instead_of_a_missing_filesystem() {
        let (_dir, registry) = registry();
        let mut record =
            SessionRecord::new("s1".into(), None, "a".into(), "nix".into(), "t".into());
        record.status = SessionStatus::Failed;
        record.error = Some(
            "service 'flue' exited with code 1: bwrap: Can't make symlink at \
             /home/agent/workdir"
                .to_string(),
        );
        registry.db.upsert(&record).unwrap();

        let result = registry.run_turn_and_wait(record, "hello".into()).await;
        assert_eq!(result.stop_reason, "error");
        assert!(
            result.output.contains("bwrap"),
            "the create failure must be what the editor sees: {}",
            result.output
        );
    }

    #[test]
    fn set_live_status_brackets_a_turn() {
        let (_dir, store) = store();
        set_live_status(&store, "s1", SessionStatus::Running);
        assert_eq!(status(&store), SessionStatus::Running);
        set_live_status(&store, "s1", SessionStatus::Idle);
        assert_eq!(status(&store), SessionStatus::Idle);
    }

    #[test]
    fn a_dropped_turn_leaves_the_session_idle() {
        let (_dir, store) = store();
        let turn = LiveTurn::begin(&store, "s1");
        assert_eq!(status(&store), SessionStatus::Running);
        drop(turn);
        assert_eq!(status(&store), SessionStatus::Idle);
        assert!(store.get("s1").unwrap().unwrap().last_active_at.is_some());
    }

    #[test]
    fn set_live_status_does_not_resurrect_terminal_sessions() {
        let (_dir, store) = store();
        if let Some(mut record) = store.get("s1").unwrap() {
            record.status = SessionStatus::Stopped;
            store.upsert(&record).unwrap();
        }
        set_live_status(&store, "s1", SessionStatus::Running);
        assert_eq!(status(&store), SessionStatus::Stopped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::update_turn_id;
    use crate::harness_runner::{deliver_http_work, HarnessRunResult, WorkTimeouts};
    use crate::session::SessionRecord;
    use crate::session_logs::{LogStream, SessionLogStore};
    use rig_core::session_wire::SessionWork;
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
                    author: None,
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
                                Default::default(),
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
                    author: None,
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

    #[tokio::test]
    async fn cancelling_a_turn_ends_it_and_lets_the_next_one_run() {
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        let session = SessionRecord::new(
            format!("s-cancel-{}", uuid::Uuid::new_v4()),
            None,
            "echo".into(),
            "nix".into(),
            "t".into(),
        );
        let work = SessionWork {
            prompt: Some("go".into()),
            context: None,
            author: None,
        };
        let id = session.id.clone();
        let mut events = bridge.turn_events();
        let cancel = {
            let bridge = bridge.clone();
            let id = id.clone();
            async move {
                // An unnamed turn has an id too.
                let turn = events.recv().await.expect("start").turn_id;
                assert!(bridge.cancel_turn(&id, &turn));
                events.recv().await.expect("end")
            }
        };
        let stuck = enqueue_session_turn(&session, Some(&work), &bridge, None, |_| {
            std::future::pending::<HarnessRunResult>()
        });
        let (result, ended) = tokio::join!(stuck, cancel);
        assert_eq!(result.stop_reason, "cancelled");
        assert_eq!(ended.stop_reason.as_deref(), Some("cancelled"));
        assert_eq!(
            bridge.transcript(&id).len(),
            1,
            "the prompt, and no made-up answer"
        );
        let next = enqueue_session_turn(&session, Some(&work), &bridge, None, |_| async {
            HarnessRunResult {
                stop_reason: "end_turn".into(),
                output: "ok".into(),
                ..Default::default()
            }
        });
        assert_eq!(next.await.stop_reason, "end_turn");
    }

    /// A service that watches turns hears of a call before anybody hears that
    /// the turn ended, and the turn ends only when it settled. The same when the
    /// turn is cancelled in the middle of a call.
    #[tokio::test]
    async fn a_turn_ends_after_the_services_that_watch_it_settled() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        let id = format!("s-watch-{}", uuid::Uuid::new_v4());
        let session = SessionRecord::new(id.clone(), None, "echo".into(), "nix".into(), "t".into());
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (output, input) = tokio::io::split(ours);
        let turns = crate::turn_watch::TurnWatch { settle_ms: 60_000 };
        let logs = SessionLogStore::new(1024);
        crate::turn_watch::register(&id, "watch", &turns, input, output, logs);
        let service = {
            let (bridge, id) = (bridge.clone(), id.clone());
            tokio::spawn(async move {
                let (hears, mut says) = tokio::io::split(theirs);
                let mut hears = BufReader::new(hears).lines();
                let mut heard = Vec::new();
                while let Some(line) = hears.next_line().await.unwrap() {
                    let event: Value = serde_json::from_str(&line).unwrap();
                    let turn = event["turnId"].as_str().unwrap().to_string();
                    heard.push(format!("{} {turn}", event["event"].as_str().unwrap()));
                    if event["event"] == "toolCall" && turn == "t2" {
                        assert!(bridge.cancel_turn(&id, &turn));
                    }
                    if event["event"] == "turnEnded" {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        assert_eq!(bridge.active_turn(&id).as_deref(), Some(turn.as_str()));
                        says.write_all(format!("{{\"settled\":\"{turn}\"}}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                }
                heard
            })
        };
        let work = SessionWork {
            prompt: Some("go".into()),
            ..Default::default()
        };
        for (turn, stop) in [("t1", "end_turn"), ("t2", "cancelled")] {
            let result = enqueue_session_turn(
                &session,
                Some(&work),
                &bridge,
                Some(turn),
                |tell| async move {
                    tell(&json!({
                        "sessionUpdate": "tool_call", "toolCallId": "c", "status": "in_progress",
                    }));
                    if turn == "t2" {
                        std::future::pending::<()>().await;
                    }
                    HarnessRunResult {
                        stop_reason: "end_turn".into(),
                        streamed_updates: true,
                        ..Default::default()
                    }
                },
            );
            assert_eq!(result.await.stop_reason, stop);
            assert!(bridge.active_turn(&id).is_none());
        }
        crate::turn_watch::unregister(&id);
        assert_eq!(
            service.await.unwrap(),
            [
                "turnStarted t1",
                "toolCall t1",
                "turnEnded t1",
                "turnStarted t2",
                "toolCall t2",
                "turnEnded t2",
            ]
        );
    }
}

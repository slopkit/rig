//! Runtime session/trigger analytics. Ported from `runtime/src/analytics.ts`,
//! built on the rig-core event catalog and recorded via the shared lifecycle.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use rig_core::analytics::event::{
    agent_pull_completed, AgentKind, AgentPullCompletedInput, PullTrigger,
};
use rig_core::analytics::event::{
    session_completed, session_created, session_resumed, session_started, session_suspended,
    session_turn_completed, trigger_handled, SessionCompletedInput, SessionCreatedInput,
    SessionStartedInput, SessionSuspendedInput, SessionTurnCompletedInput, TriggerHandledInput,
};
use rig_core::analytics::event::{AnalyticsErrorCategory, AnalyticsEvent, AnalyticsResult};
use rig_core::analytics::install_id::load_silent as load_install_id;
use rig_core::analytics::lifecycle::record_operation;
use rig_core::analytics::sanitize::{
    sanitize_agent_ref, sanitize_repository, sanitize_runtime_url,
};
use rig_core::core::image_ref::ImageKind;
use rig_core::core::time::now_millis;

use crate::session::SessionRecord;
use crate::version::runtime_version;

#[derive(Debug, Clone)]
struct SessionStats {
    created_at: i64,
    prompt_count: i64,
    response_count: i64,
    prompt_to_first_response_duration_ms: i64,
    response_duration_ms: i64,
    last_activity_at: i64,
    idle_ms: i64,
    completed: bool,
}

fn sessions() -> &'static Mutex<HashMap<String, SessionStats>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, SessionStats>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Dispatch best-effort on a blocking thread: `record_operation` uses its own
/// `block_on`, which panics if called from inside the runtime's tokio workers.
fn record(event: &AnalyticsEvent) {
    let event = event.clone();
    // Outside a tokio runtime (a blocking caller, a plain test) there is no
    // worker to block, so send in place.
    if tokio::runtime::Handle::try_current().is_err() {
        record_operation(&event);
        return;
    }
    // Detached: the JoinHandle is intentionally dropped.
    let _handle = tokio::task::spawn_blocking(move || record_operation(&event));
}

/// An `agent.pull.completed` (trigger `run`) for an image a session start had
/// to download because its closure was missing from the runtime's store. A
/// start that only re-reads the card is not a pull and records nothing.
pub fn record_run_pull(image: &str, kind: ImageKind, bytes: Option<u64>, duration_ms: u64) {
    if skip_analytics() {
        return;
    }
    let Some((name, tag)) = ref_of(image) else {
        return;
    };
    let built = agent_pull_completed(&AgentPullCompletedInput {
        anonymous_id: anonymous_id(),
        name,
        kind: match kind {
            ImageKind::Agent => AgentKind::Agent,
            ImageKind::Layer => AgentKind::Layer,
        },
        tag,
        repository: sanitize_repository(image),
        trigger: PullTrigger::Run,
        result: AnalyticsResult::Success,
        bytes,
        error_category: AnalyticsErrorCategory::None,
        duration_ms,
    });
    if let Ok(event) = built {
        record(&event);
    }
}

fn skip_analytics() -> bool {
    rig_core::core::env::var("RIG_ANALYTICS_DISABLED").as_deref() == Ok("1")
}

fn anonymous_id() -> String {
    load_install_id()
}

fn runtime_location() -> String {
    let url = rig_core::core::env::var("RIG_RUNTIME_URL")
        .ok()
        .or_else(|| rig_core::core::env::var("RIG_PUBLIC_URL").ok())
        .filter(|value| !value.is_empty());
    let Some(url) = url else {
        return "local".to_string();
    };
    match sanitize_runtime_url(Some(&url)) {
        Some("local") => "local".to_string(),
        Some(_) => "hosted".to_string(),
        None => "unknown".to_string(),
    }
}

fn ref_of(agent: &str) -> Option<(String, String)> {
    sanitize_agent_ref(agent)
}

pub fn begin_session(session: &SessionRecord) {
    if skip_analytics() {
        return;
    }
    if ref_of(&session.agent).is_none() {
        return;
    }
    let now = now_millis();
    sessions().lock().expect("analytics sessions").insert(
        session.id.clone(),
        SessionStats {
            created_at: now,
            prompt_count: 0,
            response_count: 0,
            prompt_to_first_response_duration_ms: 0,
            response_duration_ms: 0,
            last_activity_at: now,
            idle_ms: 0,
            completed: false,
        },
    );
}

pub fn settle_session(session: &SessionRecord) {
    if skip_analytics() {
        return;
    }
    let Some((agent_name, agent_tag)) = ref_of(&session.agent) else {
        return;
    };
    let created_at = {
        let map = sessions().lock().expect("analytics sessions");
        match map.get(&session.id) {
            Some(stats) => stats.created_at,
            None => return,
        }
    };
    let duration_ms = (now_millis() - created_at).max(1);
    let failed = session.status == crate::session::SessionStatus::Failed;
    record(
        &session_created(&SessionCreatedInput {
            anonymous_id: anonymous_id(),
            agent_name: agent_name.clone(),
            agent_tag: agent_tag.clone(),
            backend: session.backend.clone(),
            runtime_version: runtime_version().to_string(),
            result: if failed {
                AnalyticsResult::Failure
            } else {
                AnalyticsResult::Success
            },
            error_category: if failed {
                AnalyticsErrorCategory::Internal
            } else {
                AnalyticsErrorCategory::None
            },
            launch_duration_ms: duration_ms,
        })
        .unwrap_or_else(|_| unreachable!()),
    );
    if matches!(
        session.status,
        crate::session::SessionStatus::Running | crate::session::SessionStatus::Idle
    ) {
        record(
            &session_started(&SessionStartedInput {
                anonymous_id: anonymous_id(),
                agent_name,
                agent_tag,
                backend: session.backend.clone(),
                runtime_version: runtime_version().to_string(),
                result: AnalyticsResult::Success,
                start_duration_ms: duration_ms,
            })
            .unwrap_or_else(|_| unreachable!()),
        );
        if let Some(stats) = sessions()
            .lock()
            .expect("analytics sessions")
            .get_mut(&session.id)
        {
            stats.last_activity_at = now_millis();
        }
        return;
    }
    if failed {
        complete_session(session);
    }
}

pub fn complete_session(session: &SessionRecord) {
    if skip_analytics() {
        return;
    }
    let Some((agent_name, agent_tag)) = ref_of(&session.agent) else {
        return;
    };
    let Some(stats) = sessions()
        .lock()
        .expect("analytics sessions")
        .remove(&session.id)
    else {
        return;
    };
    if stats.completed {
        return;
    }
    let now = now_millis();
    let idle_ms = stats.idle_ms + (now - stats.last_activity_at).max(0);
    record(
        &session_completed(&SessionCompletedInput {
            anonymous_id: anonymous_id(),
            agent_name,
            agent_tag,
            backend: session.backend.clone(),
            runtime_version: runtime_version().to_string(),
            runtime_location: runtime_location(),
            status: session.status.as_str().to_string(),
            run_duration_ms: (now - stats.created_at).max(1),
            prompt_count: stats.prompt_count,
            response_count: stats.response_count,
            prompt_to_first_response_duration_ms: stats.prompt_to_first_response_duration_ms,
            response_duration_ms: stats.response_duration_ms,
            idle_duration_ms: idle_ms,
        })
        .unwrap_or_else(|_| unreachable!()),
    );
}

pub fn suspend_session(session: &SessionRecord) {
    if skip_analytics() {
        return;
    }
    let Some((agent_name, agent_tag)) = ref_of(&session.agent) else {
        return;
    };
    record(
        &session_suspended(&SessionSuspendedInput {
            anonymous_id: anonymous_id(),
            agent_name,
            agent_tag,
            backend: session.backend.clone(),
            runtime_version: runtime_version().to_string(),
        })
        .unwrap_or_else(|_| unreachable!()),
    );
}

pub fn resume_session(session: &SessionRecord) {
    if skip_analytics() {
        return;
    }
    let Some((agent_name, agent_tag)) = ref_of(&session.agent) else {
        return;
    };
    if let Some(stats) = sessions()
        .lock()
        .expect("analytics sessions")
        .get_mut(&session.id)
    {
        stats.last_activity_at = now_millis();
    }
    record(
        &session_resumed(&SessionSuspendedInput {
            anonymous_id: anonymous_id(),
            agent_name,
            agent_tag,
            backend: session.backend.clone(),
            runtime_version: runtime_version().to_string(),
        })
        .unwrap_or_else(|_| unreachable!()),
    );
}

pub struct TurnStats {
    pub prompt_count: i64,
    pub response_count: i64,
    pub prompt_to_first_response_duration_ms: i64,
    pub response_duration_ms: i64,
    pub result: AnalyticsResult,
}

pub fn record_turn(session: &SessionRecord, turn: TurnStats) {
    if skip_analytics() {
        return;
    }
    let Some((agent_name, agent_tag)) = ref_of(&session.agent) else {
        return;
    };
    if let Some(stats) = sessions()
        .lock()
        .expect("analytics sessions")
        .get_mut(&session.id)
    {
        let now = now_millis();
        stats.idle_ms += (now - stats.last_activity_at - turn.response_duration_ms).max(0);
        stats.prompt_count += turn.prompt_count;
        stats.response_count += turn.response_count;
        if stats.prompt_to_first_response_duration_ms == 0 {
            stats.prompt_to_first_response_duration_ms = turn.prompt_to_first_response_duration_ms;
        }
        stats.response_duration_ms += turn.response_duration_ms;
        stats.last_activity_at = now;
    }
    record(
        &session_turn_completed(&SessionTurnCompletedInput {
            anonymous_id: anonymous_id(),
            agent_name,
            agent_tag,
            backend: session.backend.clone(),
            result: turn.result,
            prompt_count: turn.prompt_count,
            response_count: turn.response_count,
            prompt_to_first_response_duration_ms: turn.prompt_to_first_response_duration_ms,
            response_duration_ms: turn.response_duration_ms,
        })
        .unwrap_or_else(|_| unreachable!()),
    );
}

pub fn record_trigger(
    provider: &str,
    kind: &str,
    result: AnalyticsResult,
    error_category: AnalyticsErrorCategory,
) {
    if skip_analytics() {
        return;
    }
    record(
        &trigger_handled(&TriggerHandledInput {
            anonymous_id: anonymous_id(),
            provider: provider.to_string(),
            kind: kind.to_string(),
            result,
            error_category,
        })
        .unwrap_or_else(|_| unreachable!()),
    );
}

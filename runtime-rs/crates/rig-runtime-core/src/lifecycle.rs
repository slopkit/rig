//! Idle → archived → recycled aging, and stopped → archived.

use chrono::{DateTime, Duration, Utc};

use crate::session::{SessionRecord, SessionStatus};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleAction {
    Archive(String),
    Recycle(String),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct LifecycleReport {
    pub archived: usize,
    pub recycled: usize,
    /// Unbound ACP sessions deleted because nobody picked an agent in time.
    pub unbound: usize,
}

/// Unbound sessions older than `ttl_ms` at `now`, aged from `created_at`.
///
/// An editor probe (T3 Code opens a session to read its model list) leaves one
/// behind every time, and it owns nothing but its row, so it simply goes.
pub fn due_unbound(
    records: &[impl AsRef<SessionRecord>],
    now: DateTime<Utc>,
    ttl_ms: u64,
) -> Vec<String> {
    records
        .iter()
        .map(AsRef::as_ref)
        .filter(|record| record.status == SessionStatus::Unbound)
        .filter(|record| {
            let created = parse_time(&record.created_at).unwrap_or(now);
            now - created >= Duration::milliseconds(saturating_millis(ttl_ms))
        })
        .map(|record| record.id.clone())
        .collect()
}

/// Pure selection of sessions due for a lifecycle transition at `now`.
///
/// `stopped_archive_after_ms` is runtime-wide (`RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS`):
/// an editor's `session/close` stops the session it created, and nothing else would ever
/// move it on. Once archived it takes the session's own recycle timer.
///
/// A timer of `0` never fires: a personal home declares `idleTimeoutMs = 0` and
/// `recycleAfterMs = 0` so a server it runs between logins is never
/// parked under it.
pub fn due_actions(
    records: &[impl AsRef<SessionRecord>],
    now: DateTime<Utc>,
    idle_default_ms: u64,
    recycle_default_ms: u64,
    stopped_archive_after_ms: u64,
) -> Vec<LifecycleAction> {
    let mut actions = Vec::new();
    for record in records.iter().map(AsRef::as_ref) {
        match record.status {
            SessionStatus::Idle => {
                let anchor = anchor_at(record.last_active_at.as_deref(), record, now);
                let timeout = record
                    .lifecycle
                    .as_ref()
                    .map(|l| l.idle_timeout_ms)
                    .unwrap_or(idle_default_ms);
                if timeout != 0
                    && now - anchor >= Duration::milliseconds(saturating_millis(timeout))
                {
                    actions.push(LifecycleAction::Archive(record.id.clone()));
                }
            }
            SessionStatus::Stopped => {
                // Legacy stopped records carry no `stoppedAt`; their last turn
                // is the closest earlier anchor.
                let explicit = record
                    .stopped_at
                    .as_deref()
                    .or(record.last_active_at.as_deref());
                let anchor = anchor_at(explicit, record, now);
                let after = Duration::milliseconds(saturating_millis(stopped_archive_after_ms));
                if now - anchor >= after {
                    actions.push(LifecycleAction::Archive(record.id.clone()));
                }
            }
            SessionStatus::Archived => {
                let anchor = anchor_at(record.archived_at.as_deref(), record, now);
                let after = record
                    .lifecycle
                    .as_ref()
                    .map(|l| l.recycle_after_ms)
                    .unwrap_or(recycle_default_ms);
                if after != 0 && now - anchor >= Duration::milliseconds(saturating_millis(after)) {
                    actions.push(LifecycleAction::Recycle(record.id.clone()));
                }
            }
            _ => {}
        }
    }
    actions
}

/// When a session's own `lifecycle.retentionMs` ends; `None` without one.
///
/// It counts from the last turn (or the create or resume, if no turn settled
/// after it), not from `stoppedAt` or `recycledAt`: those come later, and a
/// repeated stop moves them. A resume restarts the count.
pub fn expires_at(record: &SessionRecord) -> Option<DateTime<Utc>> {
    let retention = record.lifecycle.as_ref()?.retention_ms;
    if retention == 0 {
        return None;
    }
    let last = record
        .last_active_at
        .as_deref()
        .and_then(parse_time)
        .or_else(|| parse_time(&record.created_at))?;
    last.checked_add_signed(Duration::try_milliseconds(saturating_millis(retention))?)
}

/// Whether `record` is past its own limit at `now`. A `running`, `idle` or
/// `suspended` session can only go once nothing of it runs, which the caller
/// checks (a crash whose recovery failed leaves one `running` for good). One
/// that is unbound or still being created never had a turn.
pub fn is_expired(record: &SessionRecord, now: DateTime<Utc>) -> bool {
    !matches!(
        record.status,
        SessionStatus::Unbound | SessionStatus::Creating
    ) && expires_at(record).is_some_and(|at| at <= now)
}

/// Age an unanchored session from its `created_at`, not from `now`: a legacy
/// idle record with a missing or unparseable anchor must still age out. Only
/// when `created_at` itself is unusable do we fall back to `now`.
fn anchor_at(explicit: Option<&str>, record: &SessionRecord, now: DateTime<Utc>) -> DateTime<Utc> {
    explicit
        .and_then(parse_time)
        .or_else(|| parse_time(&record.created_at))
        .unwrap_or(now)
}

/// `u64` milliseconds as a bounded `i64`; values past `i64::MAX` clamp instead
/// of wrapping negative.
fn saturating_millis(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

pub fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_core::session_wire::SessionLifecycle;

    const HOUR: u64 = 3_600_000;

    fn record(status: SessionStatus, last: Option<&str>, archived: Option<&str>) -> SessionRecord {
        SessionRecord {
            id: "s1".into(),
            status,
            last_active_at: last.map(str::to_string),
            archived_at: archived.map(str::to_string),
            lifecycle: Some(SessionLifecycle {
                idle_timeout_ms: 900000,
                recycle_after_ms: 82800000,
                retention_ms: 0,
                keep_paths: vec![],
                persistent_home: false,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn idle_within_timeout_is_not_due() {
        let now = parse_time("2026-10-05T00:10:00.000Z").unwrap();
        let records = vec![record(
            SessionStatus::Idle,
            Some("2026-10-05T00:00:00.000Z"),
            None,
        )];
        assert!(due_actions(&records, now, 900000, 82800000, HOUR).is_empty());
    }

    #[test]
    fn idle_past_timeout_archives() {
        let now = parse_time("2026-10-05T00:16:00.000Z").unwrap();
        let records = vec![record(
            SessionStatus::Idle,
            Some("2026-10-05T00:00:00.000Z"),
            None,
        )];
        assert_eq!(
            due_actions(&records, now, 900000, 82800000, HOUR),
            vec![LifecycleAction::Archive("s1".into())]
        );
    }

    #[test]
    fn archived_past_recycle_after_recycles() {
        let now = parse_time("2026-10-06T00:00:00.000Z").unwrap();
        let records = vec![record(
            SessionStatus::Archived,
            None,
            Some("2026-10-05T00:00:00.000Z"),
        )];
        assert_eq!(
            due_actions(&records, now, 900000, 82800000, HOUR),
            vec![LifecycleAction::Recycle("s1".into())]
        );
    }

    #[test]
    fn unanchored_idle_ages_from_created_at() {
        let now = parse_time("2026-10-05T00:20:00.000Z").unwrap();
        let mut record = record(SessionStatus::Idle, None, None);
        record.created_at = "2026-10-05T00:00:00.000Z".into();
        assert_eq!(
            due_actions(&[record], now, 900000, 82800000, HOUR),
            vec![LifecycleAction::Archive("s1".into())]
        );
    }

    #[test]
    fn unparseable_anchor_ages_from_created_at() {
        let now = parse_time("2026-10-05T00:20:00.000Z").unwrap();
        let mut record = record(SessionStatus::Idle, Some("not-a-time"), None);
        record.created_at = "2026-10-05T00:00:00.000Z".into();
        assert_eq!(
            due_actions(&[record], now, 900000, 82800000, HOUR),
            vec![LifecycleAction::Archive("s1".into())]
        );
    }

    #[test]
    fn unbound_sessions_go_after_their_ttl() {
        let now = parse_time("2026-12-19T00:10:00.000Z").unwrap();
        let mut young = record(SessionStatus::Unbound, None, None);
        young.id = "young".into();
        young.created_at = "2026-12-19T00:05:00.000Z".into();
        let mut old = record(SessionStatus::Unbound, None, None);
        old.id = "old".into();
        old.created_at = "2026-12-19T00:00:00.000Z".into();
        let mut bound = record(SessionStatus::Idle, Some("2026-12-19T00:09:00.000Z"), None);
        bound.created_at = "2026-12-19T00:00:00.000Z".into();
        let records = vec![young, old, bound];
        assert_eq!(due_unbound(&records, now, 600_000), vec!["old".to_string()]);
        assert!(
            due_actions(&records, now, 900000, 82800000, HOUR).is_empty(),
            "archive and recycle never touch an unbound session"
        );
    }

    #[test]
    fn running_and_recycled_are_ignored() {
        let now = parse_time("2026-10-06T00:00:00.000Z").unwrap();
        let records = vec![
            record(
                SessionStatus::Running,
                Some("2020-01-01T00:00:00.000Z"),
                None,
            ),
            record(
                SessionStatus::Recycled,
                None,
                Some("2020-01-01T00:00:00.000Z"),
            ),
        ];
        assert!(due_actions(&records, now, 900000, 82800000, HOUR).is_empty());
    }

    fn stopped(stopped_at: Option<&str>, recycle_after_ms: u64) -> SessionRecord {
        let mut record = record(
            SessionStatus::Stopped,
            Some("2026-10-05T00:00:00.000Z"),
            None,
        );
        record.stopped_at = stopped_at.map(str::to_string);
        record.lifecycle.as_mut().unwrap().recycle_after_ms = recycle_after_ms;
        record
    }

    #[test]
    fn stopped_within_the_window_is_not_due() {
        let now = parse_time("2026-10-05T01:30:00.000Z").unwrap();
        let records = vec![stopped(Some("2026-10-05T01:00:00.000Z"), 1)];
        assert!(due_actions(&records, now, 900000, 82800000, HOUR).is_empty());
    }

    #[test]
    fn stopped_past_the_window_archives() {
        let now = parse_time("2026-10-05T02:00:00.000Z").unwrap();
        let records = vec![stopped(Some("2026-10-05T01:00:00.000Z"), 1)];
        assert_eq!(
            due_actions(&records, now, 900000, 82800000, HOUR),
            vec![LifecycleAction::Archive("s1".into())]
        );
    }

    #[test]
    fn stopped_without_stopped_at_ages_from_the_last_turn() {
        let now = parse_time("2026-10-05T01:00:00.000Z").unwrap();
        let records = vec![stopped(None, 1)];
        assert_eq!(
            due_actions(&records, now, 900000, 82800000, HOUR),
            vec![LifecycleAction::Archive("s1".into())]
        );
    }

    /// The idle timeout does not apply to a stopped session, only the stopped
    /// window does.
    #[test]
    fn the_idle_timeout_does_not_age_a_stopped_session() {
        let now = parse_time("2026-10-05T01:20:00.000Z").unwrap();
        let records = vec![stopped(Some("2026-10-05T01:00:00.000Z"), 1)];
        assert!(due_actions(&records, now, 1, 82800000, HOUR).is_empty());
    }

    /// Once a stopped session is archived, the agent's own `recycleAfterMs`
    /// decides when it is recycled, not the runtime default.
    #[test]
    fn a_stopped_then_archived_session_recycles_on_the_agent_timer() {
        let week = 7 * 24 * HOUR;
        let mut record = stopped(Some("2026-10-05T00:00:00.000Z"), week);
        record.status = SessionStatus::Archived;
        record.archived_at = Some("2026-10-05T01:00:00.000Z".into());
        let records = vec![record];
        let a_day_later = parse_time("2026-10-06T01:00:00.000Z").unwrap();
        assert!(
            due_actions(&records, a_day_later, 900000, 82800000, HOUR).is_empty(),
            "the 23 h runtime default does not override the agent's 7 days"
        );
        let a_week_later = parse_time("2026-10-12T01:00:00.000Z").unwrap();
        assert_eq!(
            due_actions(&records, a_week_later, 900000, 82800000, HOUR),
            vec![LifecycleAction::Recycle("s1".into())]
        );
    }

    /// `0` is "never" for both timers: a personal home keeps its servers.
    #[test]
    fn a_zero_timer_never_fires() {
        let mut idle = record(SessionStatus::Idle, Some("2026-01-01T00:00:00.000Z"), None);
        let mut archived = record(
            SessionStatus::Archived,
            None,
            Some("2026-01-01T00:00:00.000Z"),
        );
        archived.id = "s2".into();
        for record in [&mut idle, &mut archived] {
            let lifecycle = record.lifecycle.as_mut().unwrap();
            lifecycle.idle_timeout_ms = 0;
            lifecycle.recycle_after_ms = 0;
        }
        let much_later = parse_time("2027-01-01T00:00:00.000Z").unwrap();
        assert!(due_actions(&[idle, archived], much_later, 1, 1, HOUR).is_empty());
    }

    /// The limit counts from the last turn: neither a late `stopped_at` nor
    /// the archive and recycle marks move it.
    #[test]
    fn retention_counts_from_the_last_turn() {
        let last = "2026-10-05T00:00:00.000Z";
        let end = parse_time("2026-11-04T00:00:00.000Z").unwrap();
        let mut record = record(
            SessionStatus::Recycled,
            Some(last),
            Some("2026-10-05T00:01:00.000Z"),
        );
        record.stopped_at = Some("2026-10-20T00:00:00.000Z".into());
        record.recycled_at = Some("2026-10-20T01:00:00.000Z".into());
        assert_eq!(expires_at(&record), None, "off unless the agent sets it");
        assert!(!is_expired(&record, end));

        record.lifecycle.as_mut().unwrap().retention_ms = 30 * 24 * HOUR;
        assert_eq!(expires_at(&record), Some(end));
        assert!(is_expired(&record, end));
        assert!(!is_expired(&record, end - Duration::milliseconds(1)));

        record.last_active_at = None;
        record.created_at = last.into();
        assert_eq!(expires_at(&record), Some(end), "falls back to the create");

        for status in [SessionStatus::Creating, SessionStatus::Unbound] {
            record.status = status;
            assert!(!is_expired(&record, end));
        }

        record.lifecycle.as_mut().unwrap().retention_ms = u64::MAX;
        assert_eq!(expires_at(&record), None, "past any date is never");
    }
}

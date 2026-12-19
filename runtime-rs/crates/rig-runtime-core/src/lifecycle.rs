//! Idle → archived → recycled aging.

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
pub fn due_unbound(records: &[SessionRecord], now: DateTime<Utc>, ttl_ms: u64) -> Vec<String> {
    records
        .iter()
        .filter(|record| record.status == SessionStatus::Unbound)
        .filter(|record| {
            let created = parse_time(&record.created_at).unwrap_or(now);
            now - created >= Duration::milliseconds(saturating_millis(ttl_ms))
        })
        .map(|record| record.id.clone())
        .collect()
}

/// Pure selection of sessions due for a lifecycle transition at `now`.
pub fn due_actions(
    records: &[SessionRecord],
    now: DateTime<Utc>,
    idle_default_ms: u64,
    recycle_default_ms: u64,
) -> Vec<LifecycleAction> {
    let mut actions = Vec::new();
    for record in records {
        match record.status {
            SessionStatus::Idle => {
                let anchor = anchor_at(record.last_active_at.as_deref(), record, now);
                let timeout = record
                    .lifecycle
                    .as_ref()
                    .map(|l| l.idle_timeout_ms)
                    .unwrap_or(idle_default_ms);
                if now - anchor >= Duration::milliseconds(saturating_millis(timeout)) {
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
                if now - anchor >= Duration::milliseconds(saturating_millis(after)) {
                    actions.push(LifecycleAction::Recycle(record.id.clone()));
                }
            }
            _ => {}
        }
    }
    actions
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
    use crate::session::SessionLifecycle;

    fn record(status: SessionStatus, last: Option<&str>, archived: Option<&str>) -> SessionRecord {
        SessionRecord {
            id: "s1".into(),
            status,
            last_active_at: last.map(str::to_string),
            archived_at: archived.map(str::to_string),
            lifecycle: Some(SessionLifecycle {
                idle_timeout_ms: 900000,
                recycle_after_ms: 82800000,
                keep_paths: vec![],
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
        assert!(due_actions(&records, now, 900000, 82800000).is_empty());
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
            due_actions(&records, now, 900000, 82800000),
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
            due_actions(&records, now, 900000, 82800000),
            vec![LifecycleAction::Recycle("s1".into())]
        );
    }

    #[test]
    fn unanchored_idle_ages_from_created_at() {
        let now = parse_time("2026-10-05T00:20:00.000Z").unwrap();
        let mut record = record(SessionStatus::Idle, None, None);
        record.created_at = "2026-10-05T00:00:00.000Z".into();
        assert_eq!(
            due_actions(&[record], now, 900000, 82800000),
            vec![LifecycleAction::Archive("s1".into())]
        );
    }

    #[test]
    fn unparseable_anchor_ages_from_created_at() {
        let now = parse_time("2026-10-05T00:20:00.000Z").unwrap();
        let mut record = record(SessionStatus::Idle, Some("not-a-time"), None);
        record.created_at = "2026-10-05T00:00:00.000Z".into();
        assert_eq!(
            due_actions(&[record], now, 900000, 82800000),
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
            due_actions(&records, now, 900000, 82800000).is_empty(),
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
        assert!(due_actions(&records, now, 900000, 82800000).is_empty());
    }
}

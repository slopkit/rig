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
                let anchor = record
                    .last_active_at
                    .as_deref()
                    .and_then(parse_time)
                    .unwrap_or(now);
                let timeout = record
                    .lifecycle
                    .as_ref()
                    .map(|l| l.idle_timeout_ms)
                    .unwrap_or(idle_default_ms);
                if now - anchor >= Duration::milliseconds(timeout as i64) {
                    actions.push(LifecycleAction::Archive(record.id.clone()));
                }
            }
            SessionStatus::Archived => {
                let anchor = record
                    .archived_at
                    .as_deref()
                    .and_then(parse_time)
                    .unwrap_or(now);
                let after = record
                    .lifecycle
                    .as_ref()
                    .map(|l| l.recycle_after_ms)
                    .unwrap_or(recycle_default_ms);
                if now - anchor >= Duration::milliseconds(after as i64) {
                    actions.push(LifecycleAction::Recycle(record.id.clone()));
                }
            }
            _ => {}
        }
    }
    actions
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
        let records = vec![record(SessionStatus::Idle, Some("2026-10-05T00:00:00.000Z"), None)];
        assert!(due_actions(&records, now, 900000, 82800000).is_empty());
    }

    #[test]
    fn idle_past_timeout_archives() {
        let now = parse_time("2026-10-05T00:16:00.000Z").unwrap();
        let records = vec![record(SessionStatus::Idle, Some("2026-10-05T00:00:00.000Z"), None)];
        assert_eq!(
            due_actions(&records, now, 900000, 82800000),
            vec![LifecycleAction::Archive("s1".into())]
        );
    }

    #[test]
    fn archived_past_recycle_after_recycles() {
        let now = parse_time("2026-10-06T00:00:00.000Z").unwrap();
        let records = vec![record(SessionStatus::Archived, None, Some("2026-10-05T00:00:00.000Z"))];
        assert_eq!(
            due_actions(&records, now, 900000, 82800000),
            vec![LifecycleAction::Recycle("s1".into())]
        );
    }

    #[test]
    fn running_and_recycled_are_ignored() {
        let now = parse_time("2026-10-06T00:00:00.000Z").unwrap();
        let records = vec![
            record(SessionStatus::Running, Some("2020-01-01T00:00:00.000Z"), None),
            record(SessionStatus::Recycled, None, Some("2020-01-01T00:00:00.000Z")),
        ];
        assert!(due_actions(&records, now, 900000, 82800000).is_empty());
    }
}

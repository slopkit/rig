//! Fixtures shared by more than one ACP transport concern's tests.

use axum::http::{header, HeaderMap, HeaderValue};
use rig_runtime_core::session::{SessionRecord, SessionStatus};

pub(super) fn upgrade_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    headers
}

pub(super) fn session_record(id: &str, name: Option<&str>) -> SessionRecord {
    SessionRecord::new(
        id.to_string(),
        name.map(str::to_string),
        "deepwriter".to_string(),
        "nix".to_string(),
        "2026-11-20T00:00:00.000Z".to_string(),
    )
}

pub(super) fn unbound_record() -> SessionRecord {
    let mut record = SessionRecord::new(
        "s1".into(),
        None,
        String::new(),
        "nix".into(),
        "2026-12-19T00:00:00.000Z".into(),
    );
    record.status = SessionStatus::Unbound;
    record.acp = Some(rig_runtime_core::session::AcpBinding {
        selectable: true,
        ..Default::default()
    });
    record
}

pub(super) fn bound_record(agent: &str, selectable: bool, inner: Option<&str>) -> SessionRecord {
    let mut record = unbound_record();
    record.agent = agent.to_string();
    record.status = SessionStatus::Idle;
    record.acp = Some(rig_runtime_core::session::AcpBinding {
        selectable,
        inner_model: inner.map(str::to_string),
        guest_workdir: None,
    });
    record
}

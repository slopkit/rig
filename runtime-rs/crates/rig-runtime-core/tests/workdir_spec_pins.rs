//! Characterization pins for the workdir wire JSON: the exact serialized
//! shape of every kind, the strict parse, and the refusal of unknown kinds
//! and unknown kind fields. These assertions move unchanged when the
//! declaration moves into `rig_core::session_wire`.

use rig_runtime_core::schemas::{parse_workdir_spec, WorkdirSpec};
use serde_json::json;

#[test]
fn each_workdir_kind_serializes_to_exactly_its_keys() {
    assert_eq!(
        serde_json::to_value(WorkdirSpec::Host {
            path: "/host/project".into(),
        })
        .unwrap(),
        json!({"kind": "host", "path": "/host/project"})
    );
    assert_eq!(
        serde_json::to_value(WorkdirSpec::Persistent {
            name: "work".into(),
        })
        .unwrap(),
        json!({"kind": "persistent", "name": "work"})
    );
    assert_eq!(
        serde_json::to_value(WorkdirSpec::Clone {
            url: "https://x/y".into(),
            git_ref: None,
            depth: None,
        })
        .unwrap(),
        json!({"kind": "clone", "url": "https://x/y"})
    );
    assert_eq!(
        serde_json::to_value(WorkdirSpec::Clone {
            url: "https://x/y".into(),
            git_ref: Some("main".into()),
            depth: None,
        })
        .unwrap(),
        json!({"kind": "clone", "url": "https://x/y", "ref": "main"})
    );
    assert_eq!(
        serde_json::to_value(WorkdirSpec::Clone {
            url: "https://x/y".into(),
            git_ref: None,
            depth: Some(0),
        })
        .unwrap(),
        json!({"kind": "clone", "url": "https://x/y", "depth": 0})
    );
    assert_eq!(
        serde_json::to_value(WorkdirSpec::Clone {
            url: "https://x/y".into(),
            git_ref: Some("main".into()),
            depth: Some(12),
        })
        .unwrap(),
        json!({"kind": "clone", "url": "https://x/y", "ref": "main", "depth": 12})
    );
}

#[test]
fn workdir_kinds_parse_from_todays_exact_json() {
    assert_eq!(
        parse_workdir_spec(&json!({"kind": "host", "path": "/host/project"})),
        Some(WorkdirSpec::Host {
            path: "/host/project".into(),
        })
    );
    assert_eq!(
        parse_workdir_spec(&json!({"kind": "clone", "url": "https://x/y", "ref": "main"})),
        Some(WorkdirSpec::Clone {
            url: "https://x/y".into(),
            git_ref: Some("main".into()),
            depth: None,
        })
    );
    assert_eq!(
        parse_workdir_spec(&json!({"kind": "clone", "url": "https://x/y", "depth": 0})),
        Some(WorkdirSpec::Clone {
            url: "https://x/y".into(),
            git_ref: None,
            depth: Some(0),
        })
    );
    assert_eq!(
        parse_workdir_spec(&json!({"kind": "persistent", "name": "work"})),
        Some(WorkdirSpec::Persistent {
            name: "work".into(),
        })
    );
}

#[test]
fn unknown_workdir_kind_or_kind_field_is_refused() {
    assert_eq!(
        parse_workdir_spec(&json!({"kind": "host", "path": "/x", "extra": 1})),
        None
    );
    assert_eq!(parse_workdir_spec(&json!({"kind": "nope"})), None);
    assert_eq!(
        parse_workdir_spec(&json!({"kind": "clone", "url": "u", "git_ref": "main"})),
        None
    );
}

//! Characterization pins for the `POST /v1/sessions` request JSON: the CLI
//! builds it and the runtime parses it, so the key names, the omitted options
//! and the tolerant workdir are pinned beside the shared declaration in
//! `rig_core::session_wire`.

use std::collections::BTreeMap;

use rig_core::session_wire::{CreateSessionRequest, SessionWork, WorkdirSpec};
use serde_json::json;

#[test]
fn cli_shaped_request_serializes_to_todays_json_without_image() {
    let mut request = CreateSessionRequest {
        name: Some("demo".into()),
        agent: "deepwriter:latest".into(),
        backend: Some("nix".into()),
        work: Some(SessionWork {
            prompt: Some("do it".into()),
            context: None,
            author: None,
        }),
        workdir: None,
        guest_workdir: Some("/home/dev/project".into()),
        env: None,
        workspace: Some("/home/dev/project".into()),
        pull: Some(rig_core::registry::pull::PullPolicy::Always),
    };
    request.set_workdir(Some(WorkdirSpec::Clone {
        url: "https://gitlab.com/a/b.git".into(),
        git_ref: Some("main".into()),
        depth: Some(1),
    }));
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        json!({
            "name": "demo",
            "agent": "deepwriter:latest",
            "backend": "nix",
            "work": {"prompt": "do it"},
            "workdir": {
                "kind": "clone",
                "url": "https://gitlab.com/a/b.git",
                "ref": "main",
                "depth": 1
            },
            "guestWorkdir": "/home/dev/project",
            "workspace": "/home/dev/project",
            "pull": "always"
        })
    );
}

#[test]
fn absent_options_omit_from_the_output() {
    let request = CreateSessionRequest {
        agent: "echo".into(),
        ..CreateSessionRequest::default()
    };
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        json!({"agent": "echo"})
    );
}

#[test]
fn the_npm_client_request_parses_with_env_and_unknown_keys_ignored() {
    let request: CreateSessionRequest = serde_json::from_value(json!({
        "name": "n1",
        "agent": "agency-developer",
        "backend": "nix",
        "work": {"prompt": "hi", "context": {"role": "developer"}},
        "workdir": {"kind": "clone", "url": "https://example.com/repo.git", "ref": "main"},
        "env": {
            "KIT_TOKEN_OPERATOR": "glpat-x",
            "KIT_SESSION_NAME": "agency-operator-c1"
        },
        "futureTopLevelKey": true
    }))
    .unwrap();
    assert_eq!(request.name.as_deref(), Some("n1"));
    assert_eq!(request.agent, "agency-developer");
    assert_eq!(request.backend.as_deref(), Some("nix"));
    assert_eq!(
        serde_json::to_value(request.work.as_ref().unwrap()).unwrap(),
        json!({"prompt": "hi", "context": {"role": "developer"}})
    );
    assert_eq!(
        request.workdir_spec(),
        Some(WorkdirSpec::Clone {
            url: "https://example.com/repo.git".into(),
            git_ref: Some("main".into()),
            depth: None,
        })
    );
    let env = request.env.expect("env");
    assert_eq!(
        env,
        BTreeMap::from([
            (
                "KIT_SESSION_NAME".to_string(),
                "agency-operator-c1".to_string()
            ),
            ("KIT_TOKEN_OPERATOR".to_string(), "glpat-x".to_string()),
        ])
    );
}

#[test]
fn optionals_parse_from_absent_or_null() {
    let minimal: CreateSessionRequest = serde_json::from_value(json!({
        "agent": "echo",
        "name": null,
        "backend": null,
        "work": null,
        "workdir": null,
        "guestWorkdir": null,
        "env": null,
        "workspace": null,
        "pull": null
    }))
    .unwrap();
    assert_eq!(
        minimal,
        CreateSessionRequest {
            agent: "echo".into(),
            ..CreateSessionRequest::default()
        }
    );
}

#[test]
fn a_malformed_workdir_stays_raw_and_parses_to_none() {
    for workdir in [
        json!({"kind": "nope"}),
        json!({"kind": "host", "path": "/x", "extra": 1}),
    ] {
        let request: CreateSessionRequest = serde_json::from_value(json!({
            "agent": "echo",
            "workdir": workdir
        }))
        .unwrap();
        assert_eq!(request.workdir, Some(workdir));
        assert_eq!(request.workdir_spec(), None);
    }
    let absent: CreateSessionRequest = serde_json::from_value(json!({"agent": "echo"})).unwrap();
    assert_eq!(absent.workdir, None);
    assert_eq!(absent.workdir_spec(), None);
}

#[test]
fn debug_prints_env_keys_but_never_env_values() {
    let mut request = CreateSessionRequest {
        agent: "echo".into(),
        ..CreateSessionRequest::default()
    };
    request.env = Some(BTreeMap::from([(
        "KIT_TOKEN_OPERATOR".to_string(),
        "glpat-from-bag".to_string(),
    )]));
    let rendered = format!("{request:?}");
    assert!(rendered.contains("KIT_TOKEN_OPERATOR"), "{rendered}");
    assert!(!rendered.contains("glpat-from-bag"), "{rendered}");
}

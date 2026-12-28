//! The conversion from the runtime's [`SessionRecord`] to the shared
//! [`SessionView`] a session route answers, and the parity proof that the two
//! serialize to the same JSON.
//!
//! The conversion destructures the record and its filesystem without a rest
//! pattern: a new record field fails compilation until the view has a
//! counterpart and its default is decided. The record's secrets (`env`,
//! `envSealed`, `bag`, `bagSealed`, `homeToken`, `homeTokenSealed`) are
//! destructured to `_` and have no view field, so no attribute can put them
//! on the wire.

use rig_core::session_wire::{SessionFsView, SessionView};

use crate::session::SessionRecord;
use crate::session_fs::SessionFs;

impl From<SessionFs> for SessionFsView {
    fn from(fs: SessionFs) -> Self {
        let SessionFs {
            home_dir,
            workdir_host_path,
            guest_workdir,
            root_store_path,
            nix_upper,
            nix_work,
            nix_state,
            nix_bin,
            materialize_path,
        } = fs;
        Self {
            home_dir,
            workdir_host_path,
            // A record's guest workdir is non-optional: the response always
            // carries the key, even when an older store left it empty.
            guest_workdir: Some(guest_workdir),
            root_store_path,
            nix_upper,
            nix_work,
            nix_state,
            nix_bin,
            materialize_path,
        }
    }
}

impl From<SessionRecord> for SessionView {
    fn from(record: SessionRecord) -> Self {
        let SessionRecord {
            id,
            name,
            agent,
            backend,
            status,
            created_at,
            progress,
            work,
            env: _,
            env_sealed: _,
            token_jti,
            bag: _,
            bag_sealed: _,
            creator_token,
            handed_to,
            trigger_key,
            home_token: _,
            home_token_sealed: _,
            home_token_jti,
            home_used_at,
            workdir,
            attach_url,
            acp_url,
            web_url,
            avatar_url,
            error,
            sandbox,
            fs,
            pending_turn,
            last_active_at,
            stopped_at,
            archived_at,
            recycled_at,
            lifecycle,
            workspace,
            image_digest,
            acp,
            extra,
            unopened: _,
        } = record;
        Self {
            id,
            name,
            agent,
            backend,
            status: status.as_str().to_string(),
            created_at,
            progress,
            work,
            token_jti,
            creator_token,
            handed_to,
            trigger_key,
            home_token_jti,
            home_used_at,
            workdir,
            attach_url,
            acp_url,
            web_url,
            avatar_url,
            error,
            sandbox,
            fs: fs.map(SessionFsView::from),
            pending_turn,
            last_active_at,
            stopped_at,
            archived_at,
            recycled_at,
            lifecycle,
            workspace,
            image_digest,
            acp,
            extra,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_core::session_wire::{
        AcpBinding, AppliedSandbox, PendingTurn, SessionLifecycle, SessionWork, WorkdirSpec,
    };
    use serde_json::{json, Value};

    use crate::session::SessionStatus;

    fn minimal_record() -> SessionRecord {
        SessionRecord {
            id: "s1".into(),
            agent: "repo.slopkit.dev/agency-reviewer".into(),
            backend: "nix".into(),
            status: SessionStatus::Creating,
            created_at: "2026-12-25T00:00:00.000Z".into(),
            ..Default::default()
        }
    }

    fn full_fs() -> SessionFs {
        SessionFs {
            home_dir: "/data/sessions/s1/home".into(),
            workdir_host_path: "/data/sessions/s1/workdir".into(),
            guest_workdir: "/home/dev/project".into(),
            root_store_path: "/data/store".into(),
            nix_upper: Some("/data/sessions/s1/nix/upper".into()),
            nix_work: Some("/data/sessions/s1/nix/work".into()),
            nix_state: Some("/data/sessions/s1/nix/state".into()),
            nix_bin: Some("/data/store/nix/store/abc-nix/bin".into()),
            materialize_path: Some("/data/materialize".into()),
        }
    }

    fn full_record() -> SessionRecord {
        let mut record = minimal_record();
        record.name = Some("named".into());
        record.status = SessionStatus::Running;
        record.progress = Some("thinking".into());
        record.work = Some(SessionWork {
            prompt: Some("hello".into()),
            context: Some(json!({"conversationId": "c1"})),
            author: None,
        });
        record.token_jti = Some("jti-1".into());
        record.creator_token = Some("tok-1".into());
        record.handed_to = vec!["t1".into(), "t2".into()];
        record.trigger_key = Some("agent:gitlab:route".into());
        record.home_token_jti = Some("home-jti-1".into());
        record.home_used_at = Some("2026-12-25T00:00:30.000Z".into());
        record.workdir = Some(WorkdirSpec::Clone {
            url: "https://x/y".into(),
            git_ref: Some("main".into()),
            depth: Some(5),
        });
        record.attach_url = Some("/v1/sessions/s1/attach".into());
        record.acp_url = Some("/v1/sessions/s1/acp".into());
        record.web_url = Some("/sessions/named".into());
        record.avatar_url = Some("/v1/sessions/s1/avatar".into());
        record.error = Some("boom".into());
        record.sandbox = Some(AppliedSandbox {
            mode: "enforce".into(),
            backend: "nix".into(),
            policy_path: Some("/p".into()),
            policy: json!({"allow": ["a"]}),
            gaps: vec!["net".into()],
        });
        record.fs = Some(full_fs());
        record.pending_turn = Some(PendingTurn {
            key: "turn-1".into(),
            work: SessionWork {
                prompt: Some("next".into()),
                context: Some(json!({"k": "v"})),
                author: None,
            },
            receipt: Some(json!({"submissionId": "sub_1"})),
            started: true,
            cursor: Some(json!({"batch": 7, "index": 2})),
            spent_usd: None,
        });
        record.last_active_at = Some("2026-12-25T00:01:00.000Z".into());
        record.stopped_at = Some("2026-12-25T00:02:00.000Z".into());
        record.archived_at = Some("2026-12-25T00:03:00.000Z".into());
        record.recycled_at = Some("2026-12-25T00:04:00.000Z".into());
        record.lifecycle = Some(SessionLifecycle {
            idle_timeout_ms: 900_000,
            recycle_after_ms: 82_800_000,
            retention_ms: 16_416_000_000,
            keep_paths: vec!["~/.local/share/opencode".into()],
            persistent_home: true,
        });
        record.workspace = Some("/home/dev/project".into());
        record.image_digest = Some("sha256:abc".into());
        record.acp = Some(AcpBinding {
            selectable: true,
            inner_model: Some("deepseek-v4".into()),
            guest_workdir: Some("/home/dev/project".into()),
            created_by: Some("tok-1".into()),
        });
        record.extra.insert("legacyFlag".into(), json!(true));
        record
    }

    /// A record whose optional and nested fields sit at their defaults: the
    /// fixture that catches an over-applied `skip_serializing_if`.
    fn nested_defaults_record() -> SessionRecord {
        let mut record = minimal_record();
        record.sandbox = Some(AppliedSandbox {
            mode: "off".into(),
            backend: "nix".into(),
            policy_path: None,
            policy: json!({}),
            gaps: vec![],
        });
        record.lifecycle = Some(SessionLifecycle {
            idle_timeout_ms: 0,
            recycle_after_ms: 0,
            retention_ms: 0,
            keep_paths: vec![],
            persistent_home: false,
        });
        record.pending_turn = Some(PendingTurn {
            key: "turn-0".into(),
            work: SessionWork {
                prompt: None,
                context: None,
                author: None,
            },
            receipt: None,
            started: false,
            cursor: None,
            spent_usd: None,
        });
        record.acp = Some(AcpBinding::default());
        record.workdir = Some(WorkdirSpec::Clone {
            url: "https://x/y".into(),
            git_ref: None,
            depth: None,
        });
        record.fs = Some(SessionFs {
            home_dir: "/h".into(),
            workdir_host_path: "/w".into(),
            guest_workdir: String::new(),
            root_store_path: "/store".into(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        });
        record
    }

    fn secrets_record() -> SessionRecord {
        let mut record = full_record();
        record
            .env
            .insert("GITLAB_TOKEN".into(), "glpat-secret-env".into());
        record.env_sealed = Some("sealed-env-secret".into());
        record
            .bag
            .insert("OPENAI_API_KEY".into(), "bag-secret-value".into());
        record.bag_sealed = Some("sealed-bag-secret".into());
        record.home_token = Some("home-token-secret".into());
        record.home_token_sealed = Some("sealed-home-secret".into());
        record
    }

    /// The parity proof: the record and its view serialize to equal JSON,
    /// and the view parses that JSON back to an equal view.
    fn assert_parity(record: &SessionRecord) -> Value {
        let record_json = serde_json::to_value(record).expect("record serializes");
        let view = SessionView::from(record.clone());
        let view_json = serde_json::to_value(&view).expect("view serializes");
        assert_eq!(
            view_json, record_json,
            "record and view serialize differently"
        );
        let parsed: SessionView =
            serde_json::from_value(view_json.clone()).expect("view parses back");
        assert_eq!(parsed, view, "view does not parse back equal");
        assert_eq!(
            serde_json::to_value(&parsed).expect("parsed view serializes"),
            view_json,
            "view does not round-trip byte-identically"
        );
        view_json
    }

    #[test]
    fn absent_options_serialize_identically() {
        let json = assert_parity(&minimal_record());
        assert_eq!(
            json,
            json!({
                "id": "s1",
                "agent": "repo.slopkit.dev/agency-reviewer",
                "backend": "nix",
                "status": "creating",
                "createdAt": "2026-12-25T00:00:00.000Z",
            })
        );
    }

    #[test]
    fn populated_options_serialize_identically() {
        let json = assert_parity(&full_record());
        for key in [
            "name",
            "progress",
            "work",
            "tokenJti",
            "creatorToken",
            "handedTo",
            "triggerKey",
            "homeTokenJti",
            "homeUsedAt",
            "workdir",
            "attachUrl",
            "acpUrl",
            "webUrl",
            "avatarUrl",
            "error",
            "sandbox",
            "fs",
            "pendingTurn",
            "lastActiveAt",
            "stoppedAt",
            "archivedAt",
            "recycledAt",
            "lifecycle",
            "workspace",
            "imageDigest",
            "acp",
            "legacyFlag",
        ] {
            assert!(json.get(key).is_some(), "populated fixture lacks {key}");
        }
        assert_eq!(
            json["fs"],
            json!({
                "homeDir": "/data/sessions/s1/home",
                "workdirHostPath": "/data/sessions/s1/workdir",
                "guestWorkdir": "/home/dev/project",
                "rootStorePath": "/data/store",
                "nixUpper": "/data/sessions/s1/nix/upper",
                "nixWork": "/data/sessions/s1/nix/work",
                "nixState": "/data/sessions/s1/nix/state",
                "nixBin": "/data/store/nix/store/abc-nix/bin",
                "materializePath": "/data/materialize",
            })
        );
        assert_eq!(json["work"]["context"]["conversationId"], "c1");
        assert_eq!(json["pendingTurn"]["work"]["prompt"], "next");
        assert_eq!(json["acp"]["innerModel"], "deepseek-v4");
        assert_eq!(json["acp"]["createdBy"], "tok-1");
        assert_eq!(json["lifecycle"]["retentionMs"], 16_416_000_000u64);
        assert_eq!(json["lifecycle"]["persistentHome"], true);
    }

    #[test]
    fn nested_defaults_keep_their_exact_wire_form() {
        let json = assert_parity(&nested_defaults_record());
        assert_eq!(json["sandbox"]["policyPath"], Value::Null);
        assert_eq!(json["sandbox"]["gaps"], json!([]));
        assert_eq!(json["lifecycle"]["keepPaths"], json!([]));
        assert!(json["lifecycle"].get("retentionMs").is_none());
        assert!(json["lifecycle"].get("persistentHome").is_none());
        assert!(json["pendingTurn"].get("started").is_none());
        assert!(json["pendingTurn"].get("receipt").is_none());
        assert!(json["pendingTurn"].get("cursor").is_none());
        assert!(json["pendingTurn"]["work"].get("prompt").is_none());
        assert!(json["pendingTurn"]["work"].get("context").is_none());
        assert_eq!(json["acp"], json!({"selectable": false}));
        assert_eq!(
            json["workdir"],
            json!({"kind": "clone", "url": "https://x/y"})
        );
        assert_eq!(
            json["fs"],
            json!({
                "homeDir": "/h",
                "workdirHostPath": "/w",
                "guestWorkdir": "",
                "rootStorePath": "/store",
            })
        );
    }

    #[test]
    fn nix_overlay_fs_fields_serialize_identically() {
        let record = SessionRecord {
            fs: Some(full_fs()),
            ..minimal_record()
        };
        let json = assert_parity(&record);
        let fs = json["fs"].as_object().unwrap();
        assert_eq!(fs.len(), 9, "all nine fs fields reach the wire: {fs:?}");
        for key in [
            "nixUpper",
            "nixWork",
            "nixState",
            "nixBin",
            "materializePath",
        ] {
            assert!(fs.contains_key(key), "missing {key}");
        }
    }

    #[test]
    fn flattened_extras_round_trip_through_the_view() {
        let mut record = minimal_record();
        record
            .extra
            .insert("pluginData".into(), json!({"nested": [1, 2]}));
        record.extra.insert("legacyFlag".into(), json!(true));
        let json = assert_parity(&record);
        assert_eq!(json["pluginData"], json!({"nested": [1, 2]}));
        assert_eq!(json["legacyFlag"], json!(true));
    }

    #[test]
    fn secrets_never_reach_the_view_or_its_json() {
        let record = secrets_record();
        let json = assert_parity(&record);
        let serialized = serde_json::to_string(&json).unwrap();
        for secret_key in [
            "env",
            "envSealed",
            "bag",
            "bagSealed",
            "homeToken",
            "homeTokenSealed",
        ] {
            assert!(
                json.get(secret_key).is_none(),
                "{secret_key} leaked into the view"
            );
        }
        for secret_value in [
            "glpat-secret-env",
            "sealed-env-secret",
            "bag-secret-value",
            "sealed-bag-secret",
            "home-token-secret",
            "sealed-home-secret",
        ] {
            assert!(
                !serialized.contains(secret_value),
                "{secret_value} leaked into the serialized view"
            );
        }
    }

    #[test]
    fn every_status_name_serializes_lowercase_on_both_sides() {
        for (status, name) in [
            (SessionStatus::Creating, "creating"),
            (SessionStatus::Unbound, "unbound"),
            (SessionStatus::Running, "running"),
            (SessionStatus::Idle, "idle"),
            (SessionStatus::Suspended, "suspended"),
            (SessionStatus::Stopped, "stopped"),
            (SessionStatus::Failed, "failed"),
            (SessionStatus::Archived, "archived"),
            (SessionStatus::Recycled, "recycled"),
        ] {
            let record = SessionRecord {
                status,
                ..minimal_record()
            };
            assert_eq!(serde_json::to_value(&record).unwrap()["status"], name);
            let view = SessionView::from(record);
            assert_eq!(view.status, name);
            assert_eq!(serde_json::to_value(&view).unwrap()["status"], name);
        }
    }
}

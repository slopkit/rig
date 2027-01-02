//! Shared session HTTP wire shapes: workdir kinds, initial work, the create
//! request, the session response view, its nested objects, the session
//! filesystem and attach info.
//!
//! The runtime converts its own `SessionRecord` into [`SessionView`] and its
//! `SessionFs` into [`SessionFsView`] when a route answers; the CLI parses the
//! same types. The secret fields a record holds (`env`, `envSealed`, `bag`,
//! `bagSealed`, `homeToken`, `homeTokenSealed`) have no counterpart here, so
//! no view can serialize them.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::registry::pull::PullPolicy;

/// Discriminated union of workdir kinds, strict like the TS Zod schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum WorkdirSpec {
    Host {
        path: String,
    },
    Clone {
        url: String,
        #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
        git_ref: Option<String>,
        /// Clone depth. `0` fetches the full history; `None` falls back to
        /// `RIG_CLONE_DEPTH` and then to a depth of 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        depth: Option<u32>,
    },
    Persistent {
        name: String,
    },
}

/// Parse a workdir request value, refusing unknown kinds and unknown fields
/// inside a kind.
pub fn parse_workdir_spec(value: &serde_json::Value) -> Option<WorkdirSpec> {
    serde_json::from_value(value.clone()).ok()
}

/// Initial work included in a create request.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionWork {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Context contribution for this turn, deep-merged into the session's
    /// persisted `context.json` before the harness runs. A trigger returns
    /// `{ prompt, contextOverrides? }`; these overrides become this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Value>,
    /// Who wrote the prompt, as the client says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<PromptAuthor>,
}

/// Who wrote a prompt, in the client's own words. The transcript shows it.
/// Rig checks neither part, so it never decides what somebody may do: that is
/// the token's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "AnyAuthor")]
pub struct PromptAuthor {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct AnyAuthor {
    id: String,
    name: String,
}

impl TryFrom<AnyAuthor> for PromptAuthor {
    type Error = String;

    fn try_from(author: AnyAuthor) -> Result<Self, String> {
        for (key, value) in [("id", &author.id), ("name", &author.name)] {
            if value.is_empty() || value.len() > 200 || value.chars().any(char::is_control) {
                return Err(format!(
                    "author.{key} must have 1 to 200 bytes and no control characters"
                ));
            }
        }
        Ok(Self {
            id: author.id,
            name: author.name,
        })
    }
}

/// An in-flight work service turn the runtime replays idempotently after a
/// restart. The idempotency key makes a re-delivery an exact replay, and the
/// service derives the same submission id from it, so `read()` re-attaches to
/// the original submission instead of dispatching a duplicate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingTurn {
    /// Stable idempotency key for this turn; replayed verbatim on resume.
    pub key: String,
    /// The exact work replayed on resume (same prompt + context).
    pub work: SessionWork,
    /// Opaque receipt the work service streamed early, when seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<Value>,
    /// The turn ran and its prompt is in the transcript, so a re-delivery
    /// does not record it again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub started: bool,
    /// The work service's `cursor` of the last update the transcript holds; a
    /// re-delivery sends it as `after`. It is saved at most once a second
    /// while the turn streams, and exactly when the turn breaks off, so after
    /// a crash the transcript can repeat at most that last second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Value>,
    /// What the turn's model calls cost so far, in USD, from the work
    /// service's `costUsd` records; saved like `cursor`. A re-delivery sends
    /// it as `spentUsd`, so a run cost limit keeps counting across a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent_usd: Option<f64>,
}

/// Applied sandbox policy summary attached to a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedSandbox {
    pub mode: String,
    pub backend: String,
    pub policy_path: Option<String>,
    pub policy: Value,
    pub gaps: Vec<String>,
}

/// Resolved lifecycle policy for one session, read from the agent
/// `runtime.json` at create and frozen onto the record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLifecycle {
    pub idle_timeout_ms: u64,
    pub recycle_after_ms: u64,
    /// Delete the session, with no tombstone, this long after its last turn
    /// (`lifecycle.retentionMs`). `0`, and a record written before the field,
    /// leave it to the runtime's settings.
    #[serde(default, skip_serializing_if = "no_retention")]
    pub retention_ms: u64,
    #[serde(default)]
    pub keep_paths: Vec<String>,
    /// Recycle keeps the home (`lifecycle.persistentHome`): a session whose
    /// home is the user's workspace (a personal home).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub persistent_home: bool,
}

fn no_retention(ms: &u64) -> bool {
    *ms == 0
}

/// How an ACP client picks a session's agent: the `model` config option.
///
/// A session created over ACP without an agent offers the runner's agents as
/// models, and each harness model as `<agent> · <model>`. The bound agent is
/// [`SessionView::agent`]; this keeps what ACP needs besides it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AcpBinding {
    /// Created without an agent, so the `model` option offers the whole
    /// catalog. A session created with an agent offers only that agent.
    pub selectable: bool,
    /// The harness model picked with `<agent> · <model>`, forwarded to the
    /// harness whenever its ACP service (re)starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inner_model: Option<String>,
    /// The client's `cwd`. An unbound session has no filesystem to keep it in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_workdir: Option<String>,
    /// The token whose `session/new` created this session. Its `session/close`
    /// stops the session; any other client's only detaches that client. `None`
    /// for a session no ACP client created.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
}

/// The runtime's prepared session filesystem paths as a session response
/// emits them.
///
/// Also parses the sparse objects the ACP relay reads: `_meta.rig` carries
/// `homeDir`, `workdirHostPath` and `guestWorkdir`, and `_rig/session_fs`
/// adds `sessionId`. Unknown keys are ignored, the response's optional fields
/// default, and a missing `guestWorkdir` stays `None` (distinct from a
/// present one), so the relay keeps syncing against older runtimes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionFsView {
    pub home_dir: String,
    pub workdir_host_path: String,
    /// Guest path the host workdir is bound onto. A session response always
    /// sets it; an older runtime's `_meta.rig` omits it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_workdir: Option<String>,
    pub root_store_path: String,
    /// Per-session overlay upper for `/nix/store` (host path).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nix_upper: Option<String>,
    /// Per-session overlay work dir (host path).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nix_work: Option<String>,
    /// Per-session state dir bound at `/nix/var/nix` (host path).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nix_state: Option<String>,
    /// `/nix/store/…/bin` holding the runtime-provided `nix`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nix_bin: Option<String>,
    /// Host path of the materialized home the session started from: the base
    /// an overlay export diffs `$HOME` against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub materialize_path: Option<String>,
}

/// A session as the HTTP routes answer it.
///
/// Mirrors every field `SessionRecord` serializes, with the same camelCase
/// names and `skip_serializing_if` omissions, minus the record's secrets.
/// `status` stays an open string so a CLI accepts a status a newer runtime
/// introduces.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionView {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub agent: String,
    pub backend: String,
    pub status: String,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<SessionWork>,
    /// The JWT token whose secret bag this session holds. Not a secret: the
    /// id names the token, it does not open anything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_jti: Option<String>,
    /// The opaque token that created this session (its id): a connect link or
    /// a runner login. Not a secret.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator_token: Option<String>,
    /// Opaque tokens (their ids) this session was handed to. Not secrets.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub handed_to: Vec<String>,
    /// The trigger that created this session with no token. Not a secret.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_key: Option<String>,
    /// That token's `jti`: not a secret. The home token never enters this
    /// session itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_token_jti: Option<String>,
    /// When a client was last connected to this personal home.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_used_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workdir: Option<WorkdirSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attach_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<AppliedSandbox>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fs: Option<SessionFsView>,
    /// Set while a work-service turn is in flight, so a restart can replay it
    /// idempotently instead of losing it (or double-running it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_turn: Option<PendingTurn>,
    /// Last turn completion (or create) — the idle clock anchor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<String>,
    /// When a client stopped the session: the stopped → archived anchor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recycled_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<SessionLifecycle>,
    /// Workspace a catalog agent was built from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// OCI manifest digest of the image the session was created from, so an
    /// export or a resume names exactly that image after its tag moved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_digest: Option<String>,
    /// The ACP model selection (see [`AcpBinding`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpBinding>,
    /// Unknown fields the store round-trips.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SessionView {
    /// The name-or-id label used in human output.
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.id.clone())
    }
}

/// Body for `POST /v1/sessions`: the CLI builds it and the runtime parses it.
///
/// The union of the CLI's and the runtime's create bodies, with `image` gone:
/// the CLI sent it and the runtime never read it. `workdir` stays a raw JSON
/// value so a malformed workdir (an unknown kind or an unknown field inside a
/// kind) is dropped by [`Self::workdir_spec`] instead of failing the whole
/// request; the create then keeps the default persistent workdir. Unknown
/// top-level keys are ignored, and every optional parses from absent or `null`
/// and omits from the output when absent.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<SessionWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<Value>,
    /// Guest path the workdir is bound onto. An editor sends its project
    /// directory so the agent's file paths resolve there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_workdir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    /// Workspace directory a catalog agent builds from (`rig run` sends its
    /// project root). Ignored for image refs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// `missing`, `always` or `never`; absent picks per ref.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<PullPolicy>,
}

impl CreateSessionRequest {
    /// The request's `workdir` parsed strictly: an unknown kind or an unknown
    /// field inside a kind is `None`, so the create keeps its default
    /// persistent workdir.
    pub fn workdir_spec(&self) -> Option<WorkdirSpec> {
        self.workdir.as_ref().and_then(parse_workdir_spec)
    }

    /// Store a typed workdir as the wire JSON value, or clear it.
    ///
    /// A `WorkdirSpec` is strings and numbers in a tagged enum, so it always
    /// serializes to a JSON value; `expect` keeps that invariant explicit
    /// instead of silently clearing the workdir if a future variant breaks it.
    pub fn set_workdir(&mut self, workdir: Option<WorkdirSpec>) {
        self.workdir = workdir.map(|spec| {
            serde_json::to_value(spec).expect("a WorkdirSpec serializes to a JSON value")
        });
    }
}

impl fmt::Debug for CreateSessionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `env` can carry credentials (a token bag's base value, an operator
        // secret): print its keys only, never its values.
        let env_keys: Option<Vec<&String>> = self.env.as_ref().map(|env| env.keys().collect());
        f.debug_struct("CreateSessionRequest")
            .field("name", &self.name)
            .field("agent", &self.agent)
            .field("backend", &self.backend)
            .field("work", &self.work)
            .field("workdir", &self.workdir)
            .field("guest_workdir", &self.guest_workdir)
            .field("env", &env_keys)
            .field("workspace", &self.workspace)
            .field("pull", &self.pull)
            .finish()
    }
}

/// `attachInfo` / `shellInfo` response.
///
/// Every field carries `#[serde(default)]` so a client still parses a body an
/// older runtime answered with a key omitted. Serialization keeps all eight
/// keys present, with `null` for an absent `name`, `note` or `tty`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AttachInfo {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub websocket_path: String,
    #[serde(default)]
    pub live: bool,
    #[serde(default)]
    pub note: Option<String>,
    /// The harness terminal's socket, when the agent declares a `tty`.
    #[serde(default)]
    pub tty: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn attach_info_serializes_all_eight_keys_with_nulls_for_absent_options() {
        let with_tty = AttachInfo {
            mode: "tty".into(),
            status: "running".into(),
            session_id: "s1".into(),
            name: None,
            websocket_path: "/v1/sessions/s1/attach/ws".into(),
            live: true,
            note: None,
            tty: Some("/v1/sessions/s1/tty/ws".into()),
        };
        assert_eq!(
            serde_json::to_value(&with_tty).unwrap(),
            json!({
                "mode": "tty",
                "status": "running",
                "sessionId": "s1",
                "name": null,
                "websocketPath": "/v1/sessions/s1/attach/ws",
                "live": true,
                "note": null,
                "tty": "/v1/sessions/s1/tty/ws",
            })
        );

        let without_tty = AttachInfo {
            mode: "tty".into(),
            status: "idle".into(),
            session_id: "s2".into(),
            name: Some("writer".into()),
            websocket_path: "/v1/sessions/s2/shell/ws".into(),
            live: true,
            note: Some("no agent process".into()),
            tty: None,
        };
        assert_eq!(
            serde_json::to_value(&without_tty).unwrap(),
            json!({
                "mode": "tty",
                "status": "idle",
                "sessionId": "s2",
                "name": "writer",
                "websocketPath": "/v1/sessions/s2/shell/ws",
                "live": true,
                "note": "no agent process",
                "tty": null,
            })
        );
    }

    #[test]
    fn attach_info_tolerates_a_body_that_omits_keys() {
        let empty: AttachInfo = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty, AttachInfo::default());

        let older: AttachInfo = serde_json::from_value(json!({
            "mode": "tty",
            "status": "idle",
            "sessionId": "s1",
            "websocketPath": "/v1/sessions/s1/attach/ws",
            "live": true
        }))
        .unwrap();
        assert_eq!(
            older,
            AttachInfo {
                mode: "tty".into(),
                status: "idle".into(),
                session_id: "s1".into(),
                name: None,
                websocket_path: "/v1/sessions/s1/attach/ws".into(),
                live: true,
                note: None,
                tty: None,
            }
        );
    }

    #[test]
    fn session_fs_view_parses_the_three_key_meta_object() {
        let fs: SessionFsView = serde_json::from_value(json!({
            "homeDir": "/data/sessions/s1/home",
            "workdirHostPath": "/data/sessions/s1/workdir",
            "guestWorkdir": "/home/dev/project",
        }))
        .unwrap();
        assert_eq!(fs.home_dir, "/data/sessions/s1/home");
        assert_eq!(fs.workdir_host_path, "/data/sessions/s1/workdir");
        assert_eq!(fs.guest_workdir.as_deref(), Some("/home/dev/project"));
        assert_eq!(fs.root_store_path, "");
        assert_eq!(fs.nix_upper, None);
    }

    #[test]
    fn session_fs_view_keeps_an_absent_guest_workdir_distinct() {
        let sparse: SessionFsView = serde_json::from_value(json!({
            "homeDir": "/h",
            "workdirHostPath": "/w",
        }))
        .unwrap();
        assert_eq!(sparse.guest_workdir, None);
        let present: SessionFsView = serde_json::from_value(json!({
            "homeDir": "/h",
            "workdirHostPath": "/w",
            "guestWorkdir": "",
        }))
        .unwrap();
        assert_eq!(present.guest_workdir.as_deref(), Some(""));
        assert_ne!(sparse.guest_workdir, present.guest_workdir);
    }

    #[test]
    fn session_fs_view_ignores_the_notification_session_id() {
        let fs: SessionFsView = serde_json::from_value(json!({
            "sessionId": "s1",
            "homeDir": "/h",
            "workdirHostPath": "/w",
            "guestWorkdir": "/g",
        }))
        .unwrap();
        assert_eq!(fs.home_dir, "/h");
        assert_eq!(fs.guest_workdir.as_deref(), Some("/g"));
    }

    #[test]
    fn session_fs_view_round_trips_all_nine_fields() {
        let value = json!({
            "homeDir": "/h",
            "workdirHostPath": "/w",
            "guestWorkdir": "/home/dev/project",
            "rootStorePath": "/data/store",
            "nixUpper": "/data/sessions/s1/nix/upper",
            "nixWork": "/data/sessions/s1/nix/work",
            "nixState": "/data/sessions/s1/nix/state",
            "nixBin": "/data/store/nix/store/abc-nix/bin",
            "materializePath": "/data/materialize",
        });
        let fs: SessionFsView = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&fs).unwrap(), value);
    }

    #[test]
    fn session_view_status_stays_an_open_string() {
        let view: SessionView =
            serde_json::from_value(json!({"status": "some-future-status"})).unwrap();
        assert_eq!(view.status, "some-future-status");
        let view = SessionView {
            status: "running".into(),
            ..Default::default()
        };
        assert_eq!(serde_json::to_value(&view).unwrap()["status"], "running");
    }

    #[test]
    fn session_view_tolerates_missing_fields_and_round_trips_extras() {
        let view: SessionView = serde_json::from_value(json!({
            "id": "s1",
            "status": "running",
            "futureField": {"a": 1},
        }))
        .unwrap();
        assert_eq!(view.id, "s1");
        assert_eq!(view.agent, "");
        assert_eq!(view.handed_to, Vec::<String>::new());
        assert_eq!(view.extra["futureField"], json!({"a": 1}));
        assert_eq!(
            serde_json::to_value(&view).unwrap()["futureField"],
            json!({"a": 1})
        );
    }

    #[test]
    fn pending_turn_carries_spent_usd_only_when_known() {
        let mut turn = PendingTurn {
            key: "turn-1".into(),
            work: SessionWork {
                prompt: Some("go".into()),
                context: None,
                author: None,
            },
            receipt: None,
            started: true,
            cursor: None,
            spent_usd: None,
        };
        let value = serde_json::to_value(&turn).unwrap();
        assert!(value.get("spentUsd").is_none(), "{value}");
        assert_eq!(serde_json::from_value::<PendingTurn>(value).unwrap(), turn);

        turn.spent_usd = Some(1.25);
        let value = serde_json::to_value(&turn).unwrap();
        assert_eq!(value["spentUsd"], json!(1.25));
        assert_eq!(serde_json::from_value::<PendingTurn>(value).unwrap(), turn);
    }
}

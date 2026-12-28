//! Session records and the status machine.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::session_fs::SessionFs;
use rig_core::session_wire::{SessionWork, WorkdirSpec};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    #[default]
    Creating,
    /// An ACP session that has no agent yet: no files, no processes. Picking
    /// a model binds it, and the reaper deletes it after
    /// `RIG_UNBOUND_SESSION_TTL_MS` otherwise.
    Unbound,
    Running,
    Idle,
    Suspended,
    Stopped,
    Failed,
    Archived,
    Recycled,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::Unbound => "unbound",
            Self::Running => "running",
            Self::Idle => "idle",
            Self::Suspended => "suspended",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Archived => "archived",
            Self::Recycled => "recycled",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "creating" => Self::Creating,
            "unbound" => Self::Unbound,
            "running" => Self::Running,
            "idle" => Self::Idle,
            "suspended" => Self::Suspended,
            "stopped" => Self::Stopped,
            "failed" => Self::Failed,
            "archived" => Self::Archived,
            "recycled" => Self::Recycled,
            _ => return None,
        })
    }

    /// Statuses a client may still attach to or prompt.
    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Creating | Self::Running | Self::Idle | Self::Suspended
        )
    }

    /// Statuses that may be woken to run another turn: idle in place, archived
    /// (parked but the home survives), or stopped (processes down, home still
    /// on disk). Resume restarts processes on the existing home, so a stopped
    /// session keeps its harness transcript instead of being recreated.
    pub fn is_resumable(self) -> bool {
        matches!(self, Self::Idle | Self::Archived | Self::Stopped)
    }
}

/// An in-flight work service turn the runtime replays idempotently after a
/// restart. The idempotency key makes a re-delivery an exact replay, and the
/// service derives the same submission id from it, so `read()` re-attaches to
/// the original submission instead of dispatching a duplicate.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

/// Applied sandbox policy summary attached to a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// (`lifecycle.retentionMs`, [`crate::lifecycle::expires_at`]). `0`, and a
    /// record written before the field, leave it to the runtime's settings.
    #[serde(default, skip_serializing_if = "no_retention")]
    pub retention_ms: u64,
    #[serde(default)]
    pub keep_paths: Vec<String>,
    /// Recycle keeps the home (`lifecycle.persistentHome`): a session whose
    /// home is the user's workspace (a personal home, [`crate::homes`]).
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
/// [`SessionRecord::agent`]; this keeps what ACP needs besides it.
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
    /// The token whose `session/new` created this session
    /// ([`crate::tokens::Token::creator_id`]). Its `session/close` stops the
    /// session; any other client's only detaches that client. `None` for a
    /// session no ACP client created.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
}

/// A session as returned by the API and persisted. Unknown fields round-trip
/// through `extra`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionRecord {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub agent: String,
    pub backend: String,
    pub status: SessionStatus,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<SessionWork>,
    /// Per-session env may carry credentials (role PATs). Never serialized —
    /// that would expose them over `/v1/sessions`. `store::upsert` persists it
    /// out of band so resume/replay still has the create-time env.
    #[serde(skip_serializing)]
    pub env: BTreeMap<String, String>,
    /// `env` as the store keeps it: age-encrypted to the runner's identity key.
    /// The store opens it into `env` on read; it is never serialized.
    #[serde(default, skip_serializing)]
    pub env_sealed: Option<String>,
    /// The JWT token whose secret bag this session holds (see
    /// [`crate::token_bags`]). Not a secret: the id names the token, it does
    /// not open anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_jti: Option<String>,
    /// That token's bag as last resolved. Like `env`, never serialized; the
    /// store keeps it sealed to the runner key (`bagSealed`) so the session
    /// resumes without its caller.
    #[serde(skip_serializing)]
    pub bag: BTreeMap<String, String>,
    #[serde(default, skip_serializing)]
    pub bag_sealed: Option<String>,
    /// The opaque token that created this session (its id, as `GET
    /// /v1/tokens` lists it): a connect link or a runner login. Such a token
    /// reaches only the sessions it created ([`crate::tokens::Token::reaches_session`]).
    /// Not a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_token: Option<String>,
    /// Opaque tokens (their ids) this session was handed to: a connect
    /// ticket minted on the session's page redeems into a token that reaches
    /// this session as well as the ones it creates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handed_to: Vec<String>,
    /// The trigger that created this session with no token (a webhook
    /// carrying only the provider secret): `<agent>:<provider>:<route>`
    /// ([`crate::triggers::prompt::trigger_key`]). Only that trigger reaches
    /// it again ([`crate::triggers::prompt::trigger_may_reuse`]), and the
    /// session's tenant is `trigger:<key>`, never the operator
    /// ([`crate::session_origin::session_tenants`]). Not a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_key: Option<String>,
    /// A personal home's home token: the JWT its exec and shell
    /// entries get as `RIG_RUNTIME_TOKEN`. Like `env`, never serialized; the
    /// store keeps it sealed to the runner key (`homeTokenSealed`).
    #[serde(skip_serializing)]
    pub home_token: Option<String>,
    #[serde(default, skip_serializing)]
    pub home_token_sealed: Option<String>,
    /// That token's `jti`: not a secret. The home token never enters this
    /// session itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_token_jti: Option<String>,
    /// When a client was last connected to this personal home. Its declared
    /// service runs for a while after that
    /// ([`crate::homes::HomeService::stop_unused_after_ms`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
    pub fs: Option<SessionFs>,
    /// Set while a work-service turn is in flight, so a restart can replay it
    /// idempotently instead of losing it (or double-running it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_turn: Option<PendingTurn>,
    /// Last turn completion (or create) — the idle clock anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<String>,
    /// When a client stopped the session: the stopped → archived anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recycled_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<SessionLifecycle>,
    /// Workspace a catalog agent was built from (see [`SessionSpec::workspace`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// OCI manifest digest of the image the session was created from, so an
    /// export or a resume names exactly that image after its tag moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_digest: Option<String>,
    /// The ACP model selection (see [`AcpBinding`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpBinding>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SessionRecord {
    pub fn new(
        id: String,
        name: Option<String>,
        agent: String,
        backend: String,
        created_at: String,
    ) -> Self {
        Self {
            id,
            name,
            agent,
            backend,
            status: SessionStatus::Creating,
            created_at,
            ..Default::default()
        }
    }

    /// Caller-supplied secrets in precedence order: the token bag, then the
    /// create-time `env` on top. Runner-level (layer) secrets sit below both;
    /// context env and fixed values above, where each surface builds its env.
    pub fn secret_env(&self) -> BTreeMap<String, String> {
        let mut env = self.bag.clone();
        env.extend(self.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        env
    }

    pub fn set_bag(&mut self, bag: Option<&SessionBag>) {
        self.token_jti = bag.map(|bag| bag.jti.clone());
        self.bag = bag.map(|bag| bag.values.clone()).unwrap_or_default();
    }

    /// Take the creator a spec names: the creating JWT's bag and the
    /// creating opaque token's id.
    pub fn own_as(&mut self, spec: &SessionSpec) {
        self.set_bag(spec.bag.as_ref());
        self.creator_token = spec.creator_token.clone();
        self.trigger_key = spec.trigger_key.clone();
    }

    /// Take from `stored`, the row a create replaces, what no backend knows and
    /// what may have changed while the create ran: the ACP model selection, who
    /// holds the turn, the tokens of a personal home that starts over, and the
    /// token that owns the session with its bag: one that replaced it takes the
    /// session over, a home under another name, and a request may have resealed
    /// the bag.
    pub fn keep_from(&mut self, stored: SessionRecord) {
        self.acp = stored.acp;
        self.handed_to = stored.handed_to;
        self.home_token = stored.home_token;
        self.home_token_jti = stored.home_token_jti;
        self.home_used_at = stored.home_used_at;
        if stored.token_jti.is_some() {
            self.name = stored.name;
            self.token_jti = stored.token_jti;
            self.bag = stored.bag;
        }
    }

    /// The record as a caller that only manages the session sees it
    /// ([`crate::tokens::Token::manages_session`]): what it needs to list,
    /// stop and delete it, and none of the conversation. A managing token sits
    /// in a session that reads untrusted text, so another session's prompt,
    /// context, in-flight turn and progress line never reach it; nor do the
    /// unknown fields `extra` round-trips, which may carry the same.
    pub fn redacted_for_manager(mut self) -> Self {
        self.work = None;
        self.pending_turn = None;
        self.progress = None;
        self.extra = Map::new();
        self
    }

    /// The bag a re-created session (resume, replay) carries.
    pub fn session_bag(&self) -> Option<SessionBag> {
        self.token_jti.as_ref().map(|jti| SessionBag {
            jti: jti.clone(),
            values: self.bag.clone(),
        })
    }

    /// `name` if set, else the id — the CLI/UI address for this session.
    pub fn address(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    pub fn attach_url(&self) -> String {
        format!("/v1/sessions/{}/attach", self.id)
    }

    pub fn acp_url(&self) -> String {
        format!("/v1/sessions/{}/acp", self.id)
    }

    pub fn web_url(&self) -> String {
        format!("/sessions/{}", self.address())
    }
}

/// Apply the `GET /v1/sessions?include=` filter. `archived`/`recycled` (and
/// `unbound`, an ACP session nobody picked an agent for) are hidden by default; `all` returns everything; `archived` returns everything
/// but recycled; `recycled` returns only recycled. Unknown values behave like
/// the default.
pub fn filter_sessions_for_include(
    sessions: Vec<SessionRecord>,
    include: &str,
) -> Vec<SessionRecord> {
    sessions
        .into_iter()
        .filter(|s| match include {
            "all" => true,
            "archived" => s.status != SessionStatus::Recycled,
            "recycled" => s.status == SessionStatus::Recycled,
            _ => !matches!(
                s.status,
                SessionStatus::Archived | SessionStatus::Recycled | SessionStatus::Unbound
            ),
        })
        .collect()
}

/// Spec passed to a backend to create a session.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSpec {
    pub id: String,
    pub name: Option<String>,
    pub agent: String,
    pub backend: String,
    pub work: Option<SessionWork>,
    pub workdir: Option<WorkdirSpec>,
    /// Guest path the workdir appears at inside the sandbox. Editors send their
    /// project directory so the agent's file paths resolve in the editor.
    pub guest_workdir: Option<String>,
    pub env: BTreeMap<String, String>,
    /// Workspace directory a catalog agent builds from. The CLI sends its own
    /// project root so a local runtime builds the checkout the user is in,
    /// not the runtime's working directory.
    pub workspace: Option<String>,
    /// How the image is fetched: inventory first (`missing`), registry only
    /// (`always`), or offline (`never`). `None` picks per ref
    /// ([`rig_core::registry::pull::PullPlan::for_ref`]).
    pub pull: Option<rig_core::registry::pull::PullPolicy>,
    /// Files laid over the materialized home before anything starts: how a
    /// session forked from an overlay gets its conversation back.
    pub home_seed: Option<HomeSeed>,
    /// The creating JWT token's secret bag, resolved at create.
    pub bag: Option<SessionBag>,
    /// The creating opaque token's id ([`crate::tokens::Token::creator_token`]).
    pub creator_token: Option<String>,
    /// Set when a trigger with no token creates the session
    /// ([`SessionRecord::trigger_key`]).
    pub trigger_key: Option<String>,
}

/// A JWT token's secret bag as a session holds it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SessionBag {
    pub jti: String,
    pub values: BTreeMap<String, String>,
}

impl std::fmt::Debug for SessionBag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionBag")
            .field("jti", &self.jti)
            .field("names", &self.values.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// A home overlay to apply at create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeSeed {
    /// A directory whose tree is copied over the home.
    pub dir: String,
    /// Home paths to remove afterwards (the source session deleted them).
    pub deleted: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The administrator's grants name a home by its token's id, so a home that
    /// starts over on a new image must come back with the same token.
    #[test]
    fn a_create_keeps_the_tokens_of_the_home_it_replaces() {
        let stored = SessionRecord {
            name: Some("desk-new".into()),
            token_jti: Some("j-owner".into()),
            bag: BTreeMap::from([("KEY".to_string(), "resealed".to_string())]),
            home_token: Some("secret".into()),
            home_token_jti: Some("j-home".into()),
            home_used_at: Some("2026-12-27T00:00:00.000Z".into()),
            ..Default::default()
        };
        let mut created = SessionRecord {
            token_jti: Some("j-owner".into()),
            ..Default::default()
        };
        created.keep_from(stored.clone());
        assert_eq!(created.home_token, stored.home_token);
        assert_eq!(created.home_token_jti, stored.home_token_jti);
        assert_eq!(created.home_used_at, stored.home_used_at);
        assert_eq!(created.bag, stored.bag);
        // Another token took the home over while it started.
        let mut old = SessionRecord {
            name: Some("desk-old".into()),
            token_jti: Some("j-replaced".into()),
            ..Default::default()
        };
        old.keep_from(stored.clone());
        assert_eq!(old.name, stored.name);
        assert_eq!(old.token_jti, stored.token_jti);
        assert_eq!(old.bag, stored.bag);
    }

    /// What a backend's create does before the session's first start, whose
    /// layer secrets resolve for the record's tenants.
    #[test]
    fn a_created_record_carries_its_creator_into_the_first_start() {
        let spec = |creator: Option<&str>, trigger: Option<&str>| SessionSpec {
            id: "s1".into(),
            name: None,
            agent: "repo.slopkit.dev/agency-reviewer".into(),
            backend: "nix".into(),
            work: None,
            workdir: None,
            guest_workdir: None,
            env: Default::default(),
            workspace: None,
            pull: Default::default(),
            home_seed: None,
            bag: None,
            creator_token: creator.map(str::to_string),
            trigger_key: trigger.map(str::to_string),
        };
        let tenants = |spec: &SessionSpec| {
            let mut record = SessionRecord::new(
                spec.id.clone(),
                None,
                spec.agent.clone(),
                "nix".into(),
                "now".into(),
            );
            record.own_as(spec);
            crate::session_secrets::tenants_of_session(&record)
        };
        assert_eq!(
            tenants(&spec(None, Some("agency-reviewer:gitlab-agency:w"))),
            ["trigger:agency-reviewer:gitlab-agency:w"]
        );
        assert_eq!(tenants(&spec(Some("t1"), None)), ["token:t1"]);
        assert_eq!(tenants(&spec(None, None)), ["operator"]);
    }

    #[test]
    fn pending_turn_round_trips_camel_case() {
        let record = SessionRecord {
            id: "s1".into(),
            pending_turn: Some(PendingTurn {
                key: "turn-1".into(),
                work: SessionWork {
                    prompt: Some("hello".into()),
                    context: Some(serde_json::json!({"conversationId": "c1"})),
                },
                receipt: Some(serde_json::json!({"submissionId": "sub_ik_1"})),
                started: true,
                cursor: Some(serde_json::json!({"batch": 7, "index": 2})),
            }),
            ..Default::default()
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["pendingTurn"]["key"], "turn-1");
        assert_eq!(json["pendingTurn"]["work"]["prompt"], "hello");
        assert_eq!(json["pendingTurn"]["receipt"]["submissionId"], "sub_ik_1");
        assert_eq!(json["pendingTurn"]["cursor"]["batch"], 7);
        let back: SessionRecord = serde_json::from_value(json).unwrap();
        let pending = back.pending_turn.unwrap();
        assert_eq!(pending.key, "turn-1");
        assert_eq!(pending.work.prompt.as_deref(), Some("hello"));
        assert!(pending.started);
        assert_eq!(
            pending.cursor,
            Some(serde_json::json!({"batch": 7, "index": 2}))
        );
        // A pending turn written before these fields reads as not started.
        let old: PendingTurn = serde_json::from_value(serde_json::json!({
            "key": "turn-0", "work": {"prompt": "hi"}
        }))
        .unwrap();
        assert!(!old.started);
        assert_eq!(old.cursor, None);
    }

    #[test]
    fn env_is_never_serialized_but_still_deserializes() {
        let mut record = SessionRecord {
            id: "s1".into(),
            ..Default::default()
        };
        record
            .env
            .insert("GITLAB_TOKEN".into(), "glpat-secret".into());
        let json = serde_json::to_value(&record).unwrap();
        assert!(json.get("env").is_none(), "env must not be serialized");

        let back: SessionRecord = serde_json::from_value(
            serde_json::json!({ "env": { "GITLAB_TOKEN": "glpat-secret" } }),
        )
        .unwrap();
        assert_eq!(back.env["GITLAB_TOKEN"], "glpat-secret");
    }

    #[test]
    fn archived_is_resumable_and_recycled_is_not() {
        assert!(SessionStatus::Archived.is_resumable());
        assert!(SessionStatus::Idle.is_resumable());
        assert!(!SessionStatus::Recycled.is_resumable());
        assert!(!SessionStatus::Archived.is_live());
    }

    #[test]
    fn include_filter_hides_archived_and_recycled_by_default() {
        let record = |status: SessionStatus| SessionRecord {
            status,
            ..Default::default()
        };
        let all = vec![
            record(SessionStatus::Idle),
            record(SessionStatus::Archived),
            record(SessionStatus::Recycled),
        ];
        let default = filter_sessions_for_include(all.clone(), "");
        assert_eq!(
            default.iter().map(|r| r.status).collect::<Vec<_>>(),
            vec![SessionStatus::Idle]
        );
        let archived = filter_sessions_for_include(all.clone(), "archived");
        assert_eq!(
            archived.iter().map(|r| r.status).collect::<Vec<_>>(),
            vec![SessionStatus::Idle, SessionStatus::Archived]
        );
        let recycled = filter_sessions_for_include(all.clone(), "recycled");
        assert_eq!(
            recycled.iter().map(|r| r.status).collect::<Vec<_>>(),
            vec![SessionStatus::Recycled]
        );
        assert_eq!(filter_sessions_for_include(all, "all").len(), 3);
    }

    #[test]
    fn an_unbound_session_is_hidden_and_its_acp_state_round_trips() {
        let record = SessionRecord {
            id: "s1".into(),
            status: SessionStatus::Unbound,
            acp: Some(AcpBinding {
                selectable: true,
                inner_model: Some("deepseek-v4".into()),
                guest_workdir: Some("/home/dev/project".into()),
                created_by: Some("admin".into()),
            }),
            ..Default::default()
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["status"], "unbound");
        assert_eq!(json["acp"]["innerModel"], "deepseek-v4");
        assert_eq!(json["acp"]["guestWorkdir"], "/home/dev/project");
        let back: SessionRecord = serde_json::from_value(json).unwrap();
        assert_eq!(back.acp, record.acp);
        assert_eq!(
            SessionStatus::parse("unbound"),
            Some(SessionStatus::Unbound)
        );
        assert!(!SessionStatus::Unbound.is_live() && !SessionStatus::Unbound.is_resumable());
        assert!(filter_sessions_for_include(vec![record.clone()], "").is_empty());
        assert_eq!(filter_sessions_for_include(vec![record], "all").len(), 1);
    }

    #[test]
    fn lifecycle_fields_round_trip_camel_case() {
        let record = SessionRecord {
            id: "s1".into(),
            last_active_at: Some("2026-10-05T00:00:00.000Z".into()),
            archived_at: Some("2026-10-05T00:15:00.000Z".into()),
            lifecycle: Some(SessionLifecycle {
                idle_timeout_ms: 900000,
                recycle_after_ms: 82800000,
                retention_ms: 0,
                keep_paths: vec!["~/.local/share/opencode".into()],
                persistent_home: false,
            }),
            ..Default::default()
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["lastActiveAt"], "2026-10-05T00:00:00.000Z");
        assert_eq!(json["lifecycle"]["idleTimeoutMs"], 900000);
        assert_eq!(json["lifecycle"]["keepPaths"][0], "~/.local/share/opencode");
        let back: SessionRecord = serde_json::from_value(json).unwrap();
        assert_eq!(back.lifecycle.unwrap().keep_paths.len(), 1);
    }

    #[test]
    fn a_lifecycle_stored_before_retention_loads_and_writes_as_before() {
        let old = serde_json::json!({
            "id": "s1",
            "status": "recycled",
            "lifecycle": {"idleTimeoutMs": 900000, "recycleAfterMs": 82800000, "keepPaths": []},
        });
        let record: SessionRecord = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(record.lifecycle.as_ref().unwrap().retention_ms, 0);
        assert_eq!(
            serde_json::to_value(&record).unwrap()["lifecycle"],
            old["lifecycle"]
        );

        let mut limited = record;
        limited.lifecycle.as_mut().unwrap().retention_ms = 2592000000;
        let json = serde_json::to_value(&limited).unwrap();
        assert_eq!(json["lifecycle"]["retentionMs"], 2592000000u64);
        let back: SessionRecord = serde_json::from_value(json).unwrap();
        assert_eq!(back.lifecycle, limited.lifecycle);
    }
}

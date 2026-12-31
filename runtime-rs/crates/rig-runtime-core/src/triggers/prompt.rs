//! Trigger prompt delivery + trigger session upsert. Vendor-blind.

use std::collections::HashSet;
use std::path::Path;

use serde_json::{json, Value};

use crate::log::runtime_log;
use crate::session::{SessionRecord, SessionSpec, SessionStatus};
use crate::session_logs::{session_log_store, LogAppend, LogCategory, ProcessChannel};
use crate::session_names::{image_name_base, is_nato_sibling};
use crate::sessions::SessionRegistry;
use crate::triggers::catalog::{TriggerDecl, TriggersFile};
use crate::triggers::mustache::render_template;
use rig_core::session_wire::{SessionWork, WorkdirSpec};

/// Mustache render context: `{ payload, headers, query, body }`.
#[derive(Debug, Clone, Default)]
pub struct RenderContext {
    pub payload: Value,
    pub headers: std::collections::BTreeMap<String, String>,
    pub query: Vec<(String, String)>,
    pub body: String,
}

impl RenderContext {
    pub fn query_get(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn to_mustache_value(&self) -> Value {
        let query: serde_json::Map<String, Value> = self
            .query
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let headers: serde_json::Map<String, Value> = self
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        json!({
            "payload": if self.payload.is_null() { json!({}) } else { self.payload.clone() },
            "headers": headers,
            "query": query,
            "body": self.body,
        })
    }
}

#[derive(Debug, Clone)]
pub struct PromptSessionTarget {
    pub session_name: String,
    pub workdir: Option<WorkdirSpec>,
    pub pinned: bool,
    /// Per-session env supplied by the trigger request (e.g. the role PAT).
    /// Applied at create, and to an existing session whose env it changes
    /// (`SessionRegistry::refresh_env`).
    pub env: std::collections::BTreeMap<String, String>,
    /// The secret bag of the token the trigger request carried
    /// (`Authorization: Bearer`), if any. Applied only at create: the session
    /// then belongs to that token, as one created by `POST /v1/sessions` does.
    pub bag: Option<crate::session::SessionBag>,
    /// The non-JWT, non-administrative token the request carried, recorded as
    /// the session's creator (`Token::creator_token`).
    pub creator_token: Option<String>,
    /// The runtime token the request carried (`Authorization: Bearer`), if
    /// any. It decides which existing sessions the trigger may reach
    /// ([`trigger_may_reuse`]) and whether its `env` applies.
    pub caller: Option<crate::tokens::Token>,
    /// The trigger's key ([`trigger_key`]): what a tokenless trigger's
    /// sessions are keyed and tenanted by.
    pub trigger: Option<String>,
}

/// Whether a trigger's `x-kit-session-env` may set `key`. Names that make a
/// program load code or config (`LD_*`, `NODE_OPTIONS`, `BASH_ENV`, `PATH`,
/// `PYTHON*`, `GIT_*`), point a client somewhere else (`*_HOST`, proxies) or
/// belong to the runtime (`RIG_*`, `KIT_RUNTIME_*`) are refused, so a trigger
/// can hand a session credentials and settings, never code.
pub fn trigger_env_key_allowed(key: &str) -> bool {
    let valid = !key.is_empty()
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !key.starts_with(|c: char| c.is_ascii_digit());
    if !valid {
        return false;
    }
    let upper = key.to_ascii_uppercase();
    const EXACT: &[&str] = &[
        "PATH",
        "HOME",
        "SHELL",
        "ENV",
        "BASH_ENV",
        "IFS",
        "PS4",
        "PROMPT_COMMAND",
        "TMPDIR",
        "EDITOR",
        "VISUAL",
        "PAGER",
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
    ];
    const PREFIXES: &[&str] = &[
        "LD_",
        "DYLD_",
        "NODE_",
        "PYTHON",
        "PERL",
        "RUBY",
        "GIT_",
        "RIG_",
        "KIT_RUNTIME",
        "NIX_",
        "SSL_",
        "CURL_",
        "XDG_",
        "BASH_FUNC_",
    ];
    const SUFFIXES: &[&str] = &["_HOST", "_PROXY"];
    !(EXACT.contains(&upper.as_str())
        || PREFIXES.iter().any(|p| upper.starts_with(p))
        || SUFFIXES.iter().any(|s| upper.ends_with(s)))
}

/// A trigger's identity: `<agent>:<provider>:<route>` (the agent's image
/// name, the provider id, the route path without slashes at either end).
pub fn trigger_key(agent: &str, provider: &str, route: &str) -> String {
    format!(
        "{}:{provider}:{}",
        default_session_name(agent),
        route.trim_matches('/')
    )
}

/// Whether a trigger for `agent` may deliver to (and refresh the env of) an
/// existing `session`. The session must run the same agent: the provider
/// secret is that agent's, never another's. A trigger with a runtime token
/// reaches what that token reaches ([`crate::tokens::Token::reaches_session`]:
/// the administrative token every session, any other the sessions it
/// created). A trigger with only the provider secret reaches only sessions a
/// tokenless trigger with the same key (`key`, [`trigger_key`]: agent,
/// provider and route) created ([`SessionRecord::trigger_key`]), never one a
/// token created.
pub fn trigger_may_reuse(
    session: &SessionRecord,
    agent: &str,
    caller: Option<&crate::tokens::Token>,
    key: Option<&str>,
) -> bool {
    if default_session_name(&session.agent) != default_session_name(agent) {
        return false;
    }
    match caller {
        Some(token) => token.reaches_session(session),
        None => {
            key.is_some()
                && session.trigger_key.as_deref() == key
                && session.token_jti.is_none()
                && session.creator_token.is_none()
        }
    }
}

/// The image an agent ref names, as session names and triggers compare it:
/// `repo.slopkit.dev/agency-developer:latest` and `agency-developer` are one.
pub fn default_session_name(agent: &str) -> String {
    image_name_base(agent).unwrap_or_else(|_| agent.to_string())
}

/// Unpinned session name: template → sanitize → prefix agent leaf.
pub fn canonical_trigger_session_name(
    agent: &str,
    ctx: &RenderContext,
    template: Option<&str>,
) -> String {
    let fallback = default_session_name(agent);
    let Some(template) = template else {
        return fallback;
    };
    let rendered: String = render_template(template, &ctx.to_mustache_value())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    if rendered.is_empty() {
        return fallback;
    }
    if rendered == fallback || rendered.starts_with(&format!("{fallback}-")) {
        return rendered;
    }
    format!("{fallback}-{rendered}")
}

pub fn session_template_of(triggers: &[TriggerDecl]) -> Option<String> {
    triggers.iter().find_map(|t| t.session.clone())
}

pub fn prompt_session_target(
    agent: &str,
    ctx: &RenderContext,
    template: Option<&str>,
) -> PromptSessionTarget {
    let requested = ctx.query_get("session").map(str::to_string);
    PromptSessionTarget {
        session_name: requested
            .clone()
            .unwrap_or_else(|| canonical_trigger_session_name(agent, ctx, template)),
        workdir: workdir_from_query(&ctx.query),
        pinned: requested.is_some(),
        env: std::collections::BTreeMap::new(),
        bag: None,
        creator_token: None,
        caller: None,
        trigger: None,
    }
}

pub fn select_matching_triggers(
    triggers: &[TriggerDecl],
    provider_id: &str,
    matched_kinds: &[String],
    route_params: &std::collections::BTreeMap<String, String>,
) -> Vec<TriggerDecl> {
    let trigger_param = route_params.get("trigger");
    triggers
        .iter()
        .filter(|t| t.provider == provider_id)
        .filter(|t| matched_kinds.contains(&t.kind))
        .filter(|t| trigger_param.map(|name| name == &t.name).unwrap_or(true))
        .cloned()
        .collect()
}

pub fn select_prompt_triggers(
    triggers: &[TriggerDecl],
    provider_id: &str,
    matched_kinds: &[String],
    route_params: &std::collections::BTreeMap<String, String>,
) -> Vec<TriggerDecl> {
    select_matching_triggers(triggers, provider_id, matched_kinds, route_params)
        .into_iter()
        .filter(|t| t.prompt.is_some())
        .collect()
}

pub fn workdir_from_query(query: &[(String, String)]) -> Option<WorkdirSpec> {
    let get = |key: &str| query.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    if let Some(host) = get("workdirHost") {
        return Some(WorkdirSpec::Host { path: host });
    }
    if let Some(url) = get("workdirClone") {
        let git_ref = get("workdirRef");
        // Same contract as the session API: 0 is the full history, absent
        // leaves the runtime default (`RIG_CLONE_DEPTH`, then 1).
        let depth = get("workdirDepth").and_then(|value| value.trim().parse().ok());
        return Some(WorkdirSpec::Clone {
            url,
            git_ref,
            depth,
        });
    }
    get("workdir").map(|name| WorkdirSpec::Persistent { name })
}

/// Default trigger context: deep-merge the webhook `payload` into the session
/// context. Only a non-empty JSON object contributes; anything else is `None`.
fn context_overrides_from_payload(payload: &Value) -> Option<Value> {
    match payload {
        Value::Object(map) if !map.is_empty() => Some(payload.clone()),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedTriggerSession {
    pub status: u16,
    pub session: Option<SessionRecord>,
}

/// Terminal: nothing on disk to wake, so a prompt cannot reuse it. `stopped`
/// is not terminal — `resume` restarts its processes on the surviving home, so
/// the harness transcript is kept.
fn is_terminal(record: &SessionRecord) -> bool {
    matches!(
        record.status,
        SessionStatus::Failed | SessionStatus::Recycled
    )
}

fn live_status(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Running
            | SessionStatus::Idle
            | SessionStatus::Creating
            | SessionStatus::Suspended
            | SessionStatus::Archived
    )
}

pub async fn resolve_trigger_session(
    registry: &SessionRegistry,
    agent: &str,
    target: &PromptSessionTarget,
) -> ResolvedTriggerSession {
    let canonical = &target.session_name;
    let caller = target.caller.as_ref();
    let key = target
        .trigger
        .clone()
        .unwrap_or_else(|| default_session_name(agent));
    let may_reuse =
        |session: &SessionRecord| trigger_may_reuse(session, agent, caller, Some(key.as_str()));

    if target.pinned {
        if let Ok(Some(existing)) = registry.get_by_name(canonical) {
            if !may_reuse(&existing) {
                // Another agent's or another caller's session: nothing of it
                // is touched, and its name stays taken.
                runtime_log(format!(
                    "trigger for {agent}: session '{canonical}' is not this trigger's to reach"
                ));
                return ResolvedTriggerSession {
                    status: 403,
                    session: None,
                };
            }
            return settle_trigger_session(registry, existing, target).await;
        }
        return create_trigger_session(registry, agent, target, Some(canonical.clone())).await;
    }

    if let Ok(Some(exact)) = registry.get_by_name(canonical) {
        if !is_terminal(&exact) && may_reuse(&exact) {
            return settle_trigger_session(registry, exact, target).await;
        }
    }
    let taken = registry.take_names().unwrap_or_default();
    if let Some(sibling) = pick_nato_live(registry, canonical, &taken, &may_reuse) {
        return settle_trigger_session(registry, sibling, target).await;
    }
    let name = registry.free_name(canonical, taken).ok();
    create_trigger_session(registry, agent, target, name).await
}

fn pick_nato_live(
    registry: &SessionRegistry,
    canonical: &str,
    taken: &HashSet<String>,
    may_reuse: &dyn Fn(&SessionRecord) -> bool,
) -> Option<SessionRecord> {
    // Most deliveries name a session nobody has: then no record is read.
    if !taken.iter().any(|name| is_nato_sibling(canonical, name)) {
        return None;
    }
    let sessions = registry.list_without_secrets().unwrap_or_default();
    let mut live: Vec<&SessionRecord> = sessions
        .iter()
        .map(AsRef::as_ref)
        .filter(|s| live_status(s.status) && s.name.is_some())
        .filter(|s| may_reuse(s))
        .filter(|s| is_nato_sibling(canonical, s.name.as_deref().unwrap_or("")))
        .collect();
    live.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    // The picked session is resumed and written: read it whole.
    registry.get(&live.first()?.id).ok().flatten()
}

async fn settle_trigger_session(
    registry: &SessionRegistry,
    existing: SessionRecord,
    target: &PromptSessionTarget,
) -> ResolvedTriggerSession {
    // Only a caller with a token sets env, and only on a session it reaches
    // (checked before this is called); the webhook refuses the header
    // without one.
    let no_env = std::collections::BTreeMap::new();
    let env = if target.caller.is_some() {
        &target.env
    } else {
        &no_env
    };
    let mut session = registry
        .get(&existing.id)
        .ok()
        .flatten()
        .unwrap_or(existing);
    if session.status == SessionStatus::Creating {
        session = registry.when_settled(&session.id, 120_000).await;
    }
    // Resume before the dead check: a stopped session is dead by status but its
    // home survives, so it wakes on the existing transcript rather than being
    // rejected (and the caller falling back to a fresh session).
    if session.status.is_resumable() || session.status == SessionStatus::Suspended {
        if let Ok(resumed) = registry.resume(&session.id).await {
            session = resumed;
        }
    }
    if is_terminal(&session) {
        let why = format!("settled to {}", session.status.as_str());
        return reject(registry, &session, why);
    }
    // The trigger's env can carry a fresher credential than the one the
    // session was created with. A failed restart leaves the services stopped;
    // the turn starts them again before it runs.
    if !env.is_empty() {
        match registry.refresh_env(&session.id, env).await {
            Ok(refreshed) => session = refreshed,
            Err(err) => runtime_log(format!(
                "session {}: cannot apply the trigger's env: {}",
                session.id, err.message
            )),
        }
    }
    ResolvedTriggerSession {
        status: 202,
        session: Some(session),
    }
}

async fn create_trigger_session(
    registry: &SessionRegistry,
    agent: &str,
    target: &PromptSessionTarget,
    name: Option<String>,
) -> ResolvedTriggerSession {
    let mut spec = SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        agent: agent.to_string(),
        backend: "nix".to_string(),
        work: None,
        workdir: target.workdir.clone(),
        guest_workdir: None,
        env: if target.caller.is_some() {
            target.env.clone()
        } else {
            Default::default()
        },
        workspace: None,
        pull: Default::default(),
        home_seed: None,
        bag: target.bag.clone(),
        creator_token: target.creator_token.clone(),
        trigger_key: target.caller.is_none().then(|| {
            target
                .trigger
                .clone()
                .unwrap_or_else(|| default_session_name(agent))
        }),
    };
    match registry.create(&mut spec).await {
        Ok(session) if session.status == SessionStatus::Failed => {
            let why = format!(
                "failed to create: {}",
                session.error.clone().unwrap_or_default()
            );
            reject(registry, &session, why)
        }
        Ok(session) => ResolvedTriggerSession {
            status: 202,
            session: Some(session),
        },
        Err(err) => ResolvedTriggerSession {
            status: 409,
            session: None,
        }
        .map_err_log(err),
    }
}

impl ResolvedTriggerSession {
    fn map_err_log(self, err: rig_core::core::error::RigError) -> Self {
        runtime_log(format!("trigger session create failed: {}", err.message));
        self
    }
}

fn reject(
    registry: &SessionRegistry,
    session: &SessionRecord,
    why: String,
) -> ResolvedTriggerSession {
    let message = format!(
        "trigger prompt rejected: session '{}' {why}",
        session.address()
    );
    runtime_log(&message);
    append_trigger(registry, &session.id, &format!("{message}\n"));
    ResolvedTriggerSession {
        status: 409,
        session: Some(session.clone()),
    }
}

fn append_trigger(registry: &SessionRegistry, session_id: &str, text: &str) {
    let _ = registry;
    session_log_store().append(
        session_id,
        LogAppend::process(ProcessChannel::Stdout, text.to_string()).category(LogCategory::Trigger),
    );
}

pub struct DeliverPromptsArgs {
    pub home: String,
    pub triggers: TriggersFile,
    pub provider_id: String,
    pub matched_kind_names: Vec<String>,
    pub route_params: std::collections::BTreeMap<String, String>,
    pub agent: String,
    pub render_ctx: RenderContext,
    pub resolved: Option<ResolvedTriggerSession>,
}

/// Fan out one rendered prompt per matching trigger. Returns the webhook status.
pub async fn deliver_trigger_prompts(
    registry: &SessionRegistry,
    args: DeliverPromptsArgs,
) -> ResolvedTriggerSession {
    let targets = select_prompt_triggers(
        &args.triggers.triggers,
        &args.provider_id,
        &args.matched_kind_names,
        &args.route_params,
    );
    if targets.is_empty() {
        return ResolvedTriggerSession {
            status: 202,
            session: None,
        };
    }
    let resolved = match args.resolved {
        Some(resolved) => resolved,
        None => {
            let target = prompt_session_target(
                &args.agent,
                &args.render_ctx,
                session_template_of(&targets).as_deref(),
            );
            resolve_trigger_session(registry, &args.agent, &target).await
        }
    };
    let Some(session) = resolved.session.clone().filter(|_| resolved.status == 202) else {
        return ResolvedTriggerSession {
            status: if resolved.status == 403 { 403 } else { 409 },
            session: resolved.session,
        };
    };
    for trigger in &targets {
        let Some(prompt_rel) = &trigger.prompt else {
            continue;
        };
        let template = match crate::beneath::read_home_text(Path::new(&args.home), prompt_rel) {
            Ok(template) => template,
            Err(err) => {
                let message = format!(
                    "trigger prompt rejected: session '{}' cannot read {prompt_rel}: {err}",
                    session.address()
                );
                runtime_log(&message);
                append_trigger(registry, &session.id, &format!("{message}\n"));
                return ResolvedTriggerSession {
                    status: 500,
                    session: Some(session),
                };
            }
        };
        let prompt = render_template(&template, &args.render_ctx.to_mustache_value());
        let context = context_overrides_from_payload(&args.render_ctx.payload);
        let message = format!(
            "trigger prompt enqueue session={} promptBytes={}",
            session.address(),
            prompt.len()
        );
        runtime_log(&message);
        append_trigger(registry, &session.id, &format!("{message}\n"));
        if let Err(err) = registry
            .enqueue_turn(
                session.clone(),
                SessionWork {
                    prompt: Some(prompt),
                    context,
                    author: None,
                },
            )
            .await
        {
            // The runtime is draining for a restart: the sender must retry
            // instead of believing the payload was accepted.
            runtime_log(format!(
                "trigger prompt refused session={}: {}",
                session.address(),
                err.message
            ));
            return ResolvedTriggerSession {
                status: 503,
                session: Some(session),
            };
        }
    }
    ResolvedTriggerSession {
        status: 202,
        session: Some(session),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archived_is_live_for_triggers() {
        assert!(live_status(SessionStatus::Archived));
        assert!(!is_terminal(&SessionRecord {
            status: SessionStatus::Archived,
            ..Default::default()
        }));
    }

    #[test]
    fn stopped_is_resumable_not_terminal() {
        assert!(SessionStatus::Stopped.is_resumable());
        assert!(!is_terminal(&SessionRecord {
            status: SessionStatus::Stopped,
            ..Default::default()
        }));
        assert!(is_terminal(&SessionRecord {
            status: SessionStatus::Failed,
            ..Default::default()
        }));
    }

    #[tokio::test]
    async fn a_trigger_whose_prompt_is_missing_fails_the_delivery() {
        let (dir, registry) = crate::test_support::registry();
        let session = crate::test_support::running_session(&registry, "s1");
        let triggers = serde_json::from_value(serde_json::json!({"triggers": [
            {"name": "t", "provider": "p", "kind": "k", "prompt": "triggers/gone.md"}
        ]}))
        .unwrap();
        let delivery = deliver_trigger_prompts(
            &registry,
            DeliverPromptsArgs {
                home: dir.path().to_string_lossy().into_owned(),
                triggers,
                provider_id: "p".into(),
                matched_kind_names: vec!["k".into()],
                route_params: Default::default(),
                agent: "a".into(),
                render_ctx: Default::default(),
                resolved: Some(ResolvedTriggerSession {
                    status: 202,
                    session: Some(session),
                }),
            },
        )
        .await;
        assert_eq!(delivery.status, 500);
    }

    fn session(agent: &str, trigger_key: Option<&str>) -> SessionRecord {
        SessionRecord {
            id: "s1".into(),
            agent: agent.into(),
            trigger_key: trigger_key.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn a_tokenless_trigger_reuses_only_what_the_same_trigger_created() {
        let work = trigger_key(
            "repo.slopkit.dev/agency-developer:latest",
            "gitlab-agency",
            "/webhooks/gitlab-agency/work/",
        );
        assert_eq!(
            work,
            "agency-developer:gitlab-agency:webhooks/gitlab-agency/work"
        );
        let own = session("repo.slopkit.dev/agency-developer:latest", Some(&work));
        assert!(trigger_may_reuse(
            &own,
            "agency-developer",
            None,
            Some(&work)
        ));
        // Another route or provider of the same agent is another trigger.
        let other_route = trigger_key(
            "agency-developer",
            "gitlab-agency",
            "webhooks/gitlab-agency/review",
        );
        assert!(!trigger_may_reuse(
            &own,
            "agency-developer",
            None,
            Some(&other_route)
        ));
        assert!(!trigger_may_reuse(&own, "agency-developer", None, None));
        // An operator session of another agent, by name or not.
        let other = session("slack-agent", None);
        assert!(!trigger_may_reuse(
            &other,
            "agency-developer",
            None,
            Some(&work)
        ));
        assert!(!trigger_may_reuse(&other, "slack-agent", None, Some(&work)));
        // Same trigger, but a token created it.
        let mut tenant = session("agency-developer", Some(&work));
        tenant.creator_token = Some("abcd".into());
        assert!(!trigger_may_reuse(
            &tenant,
            "agency-developer",
            None,
            Some(&work)
        ));
        tenant.creator_token = None;
        tenant.token_jti = Some("j1".into());
        assert!(!trigger_may_reuse(
            &tenant,
            "agency-developer",
            None,
            Some(&work)
        ));
    }

    #[test]
    fn a_trigger_with_a_token_reuses_what_that_token_reaches() {
        let mut mine = session("agency-developer", None);
        mine.token_jti = Some("j1".into());
        let token = crate::tokens::Token {
            jti: Some("j1".into()),
            scopes: vec!["session:create".into()],
            ..Default::default()
        };
        assert!(trigger_may_reuse(
            &mine,
            "agency-developer",
            Some(&token),
            None
        ));
        let theirs = session("agency-developer", None);
        assert!(!trigger_may_reuse(
            &theirs,
            "agency-developer",
            Some(&token),
            None
        ));
        let admin = crate::tokens::Token::administrative();
        assert!(trigger_may_reuse(
            &theirs,
            "agency-developer",
            Some(&admin),
            None
        ));
        // Never across agents, even for the administrative token.
        assert!(!trigger_may_reuse(
            &theirs,
            "slack-agent",
            Some(&admin),
            None
        ));
    }

    /// [`pick_nato_live`] as it was when it read every session whole (`all`).
    fn picked_before(
        all: Vec<SessionRecord>,
        canonical: &str,
        may_reuse: &dyn Fn(&SessionRecord) -> bool,
    ) -> Option<SessionRecord> {
        let mut live: Vec<SessionRecord> = all
            .into_iter()
            .filter(|s| live_status(s.status) && s.name.is_some())
            .filter(|s| may_reuse(s))
            .filter(|s| is_nato_sibling(canonical, s.name.as_deref().unwrap_or("")))
            .collect();
        live.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        live.into_iter().next()
    }

    #[test]
    fn every_caller_gets_the_sibling_it_got_when_all_sessions_were_opened() {
        use crate::tokens::Token;
        const STATUSES: [SessionStatus; 9] = [
            SessionStatus::Creating,
            SessionStatus::Unbound,
            SessionStatus::Running,
            SessionStatus::Idle,
            SessionStatus::Suspended,
            SessionStatus::Stopped,
            SessionStatus::Failed,
            SessionStatus::Archived,
            SessionStatus::Recycled,
        ];
        let (_dir, registry) = crate::test_support::registry();
        let store = registry.store();
        let mut seed = 10u64;
        let mut pick = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let id = |id: &str| Some(id.to_string());
        for (group, nato) in (0..12).flat_map(|g| ["", "-alpha", "-bravo", "-echo"].map(|n| (g, n)))
        {
            // Some have siblings, but not the first one.
            if group > 6 && nato == "-alpha" {
                continue;
            }
            let mut record = SessionRecord {
                id: format!("id-{group}{nato}"),
                name: Some(format!("dev-{group}{nato}")),
                status: STATUSES[pick(9)],
                created_at: format!("2026-12-10T09:00:{:02}.000Z", pick(60)),
                ..session(["dev", "dev", "dev", "ops"][pick(4)], None)
            };
            match pick(6) {
                0 => record.token_jti = id("me"),
                1 => record.creator_token = id("link"),
                2 => record.handed_to = vec!["link".into()],
                _ => record.trigger_key = id(["work", "work", "review"][pick(3)]),
            }
            if pick(4) == 0 {
                // Sealed to a key this runner does not have.
                record.extra.insert("envSealed".into(), json!("AAAA"));
            } else {
                record.env = [("MR".to_string(), format!("{group}{nato}"))].into();
                record.bag = [("KIT_TOKEN".to_string(), "kit".to_string())].into();
            }
            store.upsert(&record).unwrap();
        }
        let callers = [
            None,
            Some(Token::administrative()),
            Some(Token {
                jti: id("me"),
                ..Default::default()
            }),
            Some(Token {
                opaque_id: id("link"),
                ..Default::default()
            }),
            Some(Token {
                session_id: id("id-3-alpha"),
                ..Default::default()
            }),
        ];
        let mut found = 0;
        let mut compare = |after: &str| {
            let taken = registry.take_names().unwrap();
            let all = registry.list().unwrap();
            let names = all.iter().filter_map(|s| s.name.clone());
            assert_eq!(taken, names.collect(), "{after}");
            for group in 0..13 {
                for caller in &callers {
                    for key in ["work", "review"] {
                        let may_reuse = |s: &SessionRecord| {
                            trigger_may_reuse(s, "dev", caller.as_ref(), Some(key))
                        };
                        let canonical = format!("dev-{group}");
                        let now = pick_nato_live(&registry, &canonical, &taken, &may_reuse);
                        let before = picked_before(all.clone(), &canonical, &may_reuse);
                        // Debug shows the secrets too.
                        assert_eq!(
                            format!("{now:?}"),
                            format!("{before:?}"),
                            "{canonical} for {caller:?} after: {after}"
                        );
                        found += usize::from(now.is_some_and(|s| !s.env.is_empty()));
                    }
                }
            }
        };
        compare("nothing");
        let mut record = registry.get("id-2-alpha").unwrap().unwrap();
        record.name = Some("dev-12-alpha".into());
        record.status = SessionStatus::Idle;
        store.upsert(&record).unwrap();
        compare("rename");
        registry.hand_to("id-4-bravo", "link").unwrap();
        compare("share");
        store.delete("id-5-echo").unwrap();
        compare("delete");
        store
            .tombstone("id-6-echo", "2026-12-11T09:00:00.000Z")
            .unwrap();
        compare("delete and keep the transcript");
        assert!(found > 40, "compared {found} siblings with secrets");
    }

    /// Sealed values that this key cannot open are logged when somebody tries:
    /// a read that logs nothing opened nothing. Opening them took a delivery
    /// a second with 1000 sessions.
    #[tokio::test]
    async fn a_new_session_opens_no_other_sessions_secrets() {
        let (dir, registry) = crate::test_support::registry();
        for (name, status) in [
            ("dev", SessionStatus::Failed),
            ("other", SessionStatus::Idle),
        ] {
            let record = SessionRecord {
                id: format!("id-{name}"),
                name: Some(name.into()),
                status,
                env: [("MR".to_string(), "42".to_string())].into(),
                bag: [("KIT_TOKEN".to_string(), "kit".to_string())].into(),
                ..session("dev", Some("work"))
            };
            registry.store().upsert(&record).unwrap();
        }
        drop(registry);
        std::fs::remove_file(dir.path().join("runner/identity")).unwrap();
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            crate::sessions::LifecycleDefaults {
                idle_timeout_ms: 0,
                recycle_after_ms: 0,
            },
        )
        .unwrap();
        let opened = || {
            let lines = crate::log::take_lines();
            lines.iter().filter(|l| l.contains("cannot open")).count()
        };
        opened();

        let ctx = RenderContext::default();
        let mut target = prompt_session_target("dev", &ctx, None);
        target.trigger = Some("work".into());
        // `get_by_name` reads the one session the delivery names.
        registry.get_by_name("dev").unwrap();
        assert_eq!(opened(), 2, "the env and the bag of `dev`");
        // No image `dev` to start here; the name is what counts.
        resolve_trigger_session(&registry, "dev", &target).await;
        assert!(registry.get_by_name("dev-alpha").unwrap().is_some());
        registry
            .begin_create(&mut crate::test_support::spec_named("another"))
            .unwrap();
        assert_eq!(opened(), 0);

        registry.list().unwrap();
        assert_eq!(opened(), 2, "the env and the bag of `other`");
    }

    #[test]
    fn trigger_env_refuses_keys_that_change_what_runs() {
        for key in [
            "NODE_OPTIONS",
            "LD_PRELOAD",
            "BASH_ENV",
            "PATH",
            "GITLAB_HOST",
            "https_proxy",
            "PYTHONPATH",
            "GIT_SSH_COMMAND",
            "RIG_RUNTIME_URL",
            "BASH_FUNC_x%%",
            "1ABC",
            "",
            "A=B",
        ] {
            assert!(!trigger_env_key_allowed(key), "{key} must be refused");
        }
        for key in [
            "GITLAB_TOKEN",
            "KIT_MEMORY_URL",
            "MEM_ASK_TOKEN",
            "quickpage_key",
        ] {
            assert!(trigger_env_key_allowed(key), "{key} is plain data");
        }
    }
}

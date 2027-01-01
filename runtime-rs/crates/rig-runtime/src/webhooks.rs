//! Webhook / trigger ingress: `POST /v1/agents/:agent/<route>`.
//!
//! Not bearer-guarded — the provider secret is the credential. Ported from
//! `runtime/src/routes/webhooks.ts`.
//!
//! A request may also carry a runtime token as `Authorization: Bearer`. It
//! admits nothing (the provider secret still does), but a session the trigger
//! creates then belongs to that token and gets its secret bag, as one created by
//! `POST /v1/sessions` would; a session the token created is resealed with its
//! bag before the prompt is delivered. A presented token must be valid, bound
//! to no session, hold `session:create` and admit the agent: anything else is
//! refused rather than silently creating a session without the caller's bag.

use std::collections::BTreeMap;
use std::path::Path as StdPath;

use axum::{
    extract::{Path, RawQuery, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use rig_core::core::url::percent_decode;
use rig_core::registry::local_images::{find_agent_materialize_path, open_rig_db};
use rig_runtime_core::tokens::{scope, Token};
use rig_runtime_core::triggers::{
    auth::{verify_provider_auth, AuthContext},
    catalog::{match_route, read_trigger_providers, read_triggers},
    dedup::{dedup_key, DedupContext},
    handler::{run_matching_handlers, RunHandlersArgs},
    matching::{match_kinds, MatchContext},
    mustache::render_template,
    prompt::{
        deliver_trigger_prompts, prompt_session_target, session_template_of, DeliverPromptsArgs,
        RenderContext,
    },
};
use serde_json::{json, Value};

use crate::AppState;

/// Header carrying per-session env as a JSON object of string values.
const SESSION_ENV_HEADER: &str = "x-kit-session-env";

fn session_env_from_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    headers
        .get(SESSION_ENV_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(raw).ok())
        .unwrap_or_default()
}

pub async fn webhook(
    State(state): State<AppState>,
    Path((agent, route)): Path<(String, String)>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    body: String,
) -> Response {
    // Who is calling comes first: a bad bearer fails before anything is
    // resolved, and what the runtime may fetch for the agent depends on it.
    let caller = match crate::auth::bearer_credential(&headers) {
        None => None,
        Some(raw) => match state.tokens.validate(&raw) {
            Some(token) => match admit_trigger_caller(&token, &agent) {
                Ok(()) => Some((raw, token)),
                Err(refusal) => return refusal.into_response(),
            },
            None => return crate::reject::unauthorized(),
        },
    };
    let fetch = webhook_fetch(caller.as_ref().map(|(_, token)| token));
    // A trigger's env reaches a session only from a runtime token: the
    // provider secret is shared with whatever holds it.
    let requested_env = session_env_from_headers(&headers);
    if headers.contains_key(SESSION_ENV_HEADER) && caller.is_none() {
        return (
            StatusCode::FORBIDDEN,
            "x-kit-session-env needs a runtime token (Authorization: Bearer)\n",
        )
            .into_response();
    }
    let home = match resolve_agent_home(&state, &agent, fetch).await {
        Ok(home) => home,
        Err(_) => return (StatusCode::NOT_FOUND, "unknown agent\n").into_response(),
    };
    let Some(providers) = read_trigger_providers(&home) else {
        return (StatusCode::NOT_FOUND, "no trigger providers\n").into_response();
    };
    let Some((provider, params)) = match_route(&route, &providers.providers) else {
        return (StatusCode::NOT_FOUND, "no route\n").into_response();
    };

    // Who this request acts for: the caller's token, else the trigger itself
    // (`trigger:<agent>:<provider>:<route>`), never the operator, since the
    // provider secret is not the operator's token.
    let trigger = rig_runtime_core::triggers::prompt::trigger_key(&agent, &provider.id, &route);
    let tenants = match &caller {
        Some((_, token)) if token.is_administrative() => {
            vec![rig_runtime_core::session_origin::OPERATOR_TENANT.to_string()]
        }
        Some((_, token)) => rig_runtime_core::session_origin::session_tenants(
            token.jti.as_deref(),
            token.creator_token().as_deref(),
            None,
        ),
        None => rig_runtime_core::session_origin::session_tenants(None, None, Some(&trigger)),
    };
    // The layer's manifest, resolved like a session's of those tenants: only
    // the host variables the operator lists for them. Handlers get these.
    let secrets: BTreeMap<String, String> =
        rig_runtime_core::harness_runner::session_secrets_for_root(
            StdPath::new(&home),
            &agent,
            tenants,
        )
        .into_iter()
        .collect();
    // The provider's own secret is resolved for this check alone: it is never
    // session env, and handlers do not get it either.
    let Some(secret) = rig_runtime_core::harness_runner::provider_auth_secret(
        StdPath::new(&home),
        &agent,
        &provider.auth.env,
    ) else {
        return (StatusCode::SERVICE_UNAVAILABLE, "provider secret missing\n").into_response();
    };

    let query = parse_query(raw_query.as_deref());
    let lowered = lower_headers(&headers);
    let auth_ctx = AuthContext {
        headers: lowered.clone(),
        query: query.clone(),
        body: body.clone(),
    };
    if !verify_provider_auth(provider, &secret, &auth_ctx) {
        return crate::reject::unauthorized();
    }
    // Before the dedup record, so a retry is not taken for a duplicate.
    let triggers = match read_triggers(&home) {
        Ok(file) => file.map(|f| f.triggers).unwrap_or_default(),
        Err(err) => {
            tracing::warn!("webhook agent {agent}: cannot read its triggers.json: {err}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "the agent's triggers cannot be read\n",
            )
                .into_response();
        }
    };
    // A host workdir from the query is the operator's to hand over.
    if query.iter().any(|(key, _)| key == "workdirHost") {
        let administrative = caller
            .as_ref()
            .is_some_and(|(_, token)| token.is_administrative());
        if let Some(reason) = rig_runtime_core::session_ns::host_workdir_refusal(administrative) {
            return (StatusCode::FORBIDDEN, format!("{reason}\n")).into_response();
        }
    }

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let payload: Value = if content_type.is_empty() || content_type.contains("json") {
        serde_json::from_str(&body).unwrap_or(Value::Null)
    } else {
        Value::Null
    };

    let match_ctx = MatchContext {
        headers: lowered.clone(),
        payload: payload.clone(),
    };
    let matched = match_kinds(provider, &match_ctx);
    if matched.is_empty() {
        return StatusCode::NO_CONTENT.into_response();
    }
    let matched_names: Vec<String> = matched.iter().map(|(name, _)| name.to_string()).collect();

    // Dedup on the first matching kind.
    if let Some((_, kind)) = matched.first() {
        let dedup_ctx = DedupContext {
            headers: lowered.clone(),
            payload: payload.clone(),
        };
        if let Some(key) = dedup_key(kind, &dedup_ctx) {
            if state
                .registry
                .is_webhook_duplicate(&agent, &matched_names[0], &key)
                .unwrap_or(false)
            {
                return StatusCode::NO_CONTENT.into_response();
            }
            let _ = state
                .registry
                .record_webhook_dedup(&agent, &matched_names[0], &key);
        }
    }

    let render_ctx = RenderContext {
        payload: payload.clone(),
        headers: lowered.clone(),
        query: query.clone(),
        body: body.clone(),
    };

    // `respond` kinds short-circuit with a rendered body.
    for (_, kind) in &matched {
        if let Some(respond) = &kind.respond {
            let content_type = respond
                .content_type
                .clone()
                .unwrap_or_else(|| "text/plain; charset=utf-8".to_string());
            let rendered = render_template(&respond.body, &render_ctx.to_mustache_value());
            return (
                StatusCode::OK,
                [(header::CONTENT_TYPE, content_type)],
                rendered,
            )
                .into_response();
        }
    }

    // Resolve the session once so handler IO can be teed onto it.
    let needs_session = triggers.iter().any(|t| {
        (t.prompt.is_some() || t.session.is_some())
            && matched_names.contains(&t.kind)
            && t.provider == provider.id
    });
    let resolved = if needs_session {
        let template = session_template_of(&triggers);
        let mut target = prompt_session_target(&agent, &render_ctx, template.as_deref());
        if let Some(key) =
            rig_runtime_core::harness_runner::refused_session_env(&requested_env, |value| {
                state.tokens.is_administrative_secret(value)
            })
        {
            tracing::warn!("trigger for {agent}: x-kit-session-env {key} refused (a runtime or provider secret)");
            return (
                StatusCode::BAD_REQUEST,
                format!("x-kit-session-env {key} is refused: a session never holds a runtime token or a trigger provider secret\n"),
            )
                .into_response();
        }
        target.env = requested_env
            .into_iter()
            .filter(|(key, _)| {
                let allowed = rig_runtime_core::triggers::prompt::trigger_env_key_allowed(key);
                if !allowed {
                    tracing::warn!("trigger for {agent}: x-kit-session-env {key} refused");
                }
                allowed
            })
            .collect();
        target.caller = caller.as_ref().map(|(_, token)| token.clone());
        target.trigger = Some(trigger.clone());
        if let Some((raw, token)) = &caller {
            target.bag = match state.tokens.creation_bag(token) {
                Ok(bag) => bag,
                Err(err) => {
                    tracing::warn!(
                        "trigger for {agent}: cannot open the caller's bag: {}",
                        err.message
                    );
                    return (StatusCode::INTERNAL_SERVER_ERROR, "cannot open token bag\n")
                        .into_response();
                }
            };
            target.creator_token = token.creator_token();
            // A session this token created takes the bag's current values
            // before the prompt reaches it (a rotated PAT, for one).
            if target.pinned && token.jti.is_some() {
                let state = state.clone();
                let raw = raw.clone();
                let name = target.session_name.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    crate::token_routes::refresh_session_bag(&state, &raw, &name)
                })
                .await;
            }
        }
        // A named persistent workdir is its first opener's: the bearer's
        // tenant, else whoever holds the agent's webhook secret.
        if let Some(rig_core::session_wire::WorkdirSpec::Persistent { name }) = &target.workdir {
            let claimant = match &caller {
                Some((_, token)) => token.tenant(),
                None => Some(format!("agent:{agent}")),
            };
            if let Err(err) =
                state
                    .registry
                    .claim_workdir(target.workdir.as_ref(), name, claimant.as_deref())
            {
                return (StatusCode::FORBIDDEN, format!("{}\n", err.message)).into_response();
            }
        }
        Some(
            rig_runtime_core::triggers::prompt::resolve_trigger_session(
                &state.registry,
                &agent,
                &target,
            )
            .await,
        )
    } else {
        None
    };

    if resolved.as_ref().is_some_and(|r| r.status == 403) {
        return (
            StatusCode::FORBIDDEN,
            "the session is not this trigger's to reach\n",
        )
            .into_response();
    }

    let session_id = resolved
        .as_ref()
        .and_then(|r| r.session.as_ref())
        .map(|s| s.id.clone());
    let fs = resolved
        .as_ref()
        .and_then(|r| r.session.as_ref())
        .and_then(|s| s.fs.clone());

    // A handler that fires before its session exists runs in a throwaway
    // sandbox on the agent's session root, never on the host.
    let handler_without_session = fs.is_none()
        && triggers.iter().any(|t| {
            t.handler.is_some() && matched_names.contains(&t.kind) && t.provider == provider.id
        });
    let agent_root = if handler_without_session {
        match state.registry.resolve_agent_root(&agent, fetch).await {
            Ok(root) => Some(root),
            Err(err) => {
                tracing::warn!(
                    "trigger for {agent}: no session root for its handlers: {}",
                    err.message
                );
                None
            }
        }
    } else {
        None
    };

    let stdin = json!({
        "headers": lowered,
        "query": query_object(&query),
        "payload": payload,
        "body": body,
    })
    .to_string();

    let _ = run_matching_handlers(RunHandlersArgs {
        home: home.clone(),
        fs,
        triggers: triggers.clone(),
        provider_id: provider.id.clone(),
        matched_kind_names: matched_names.clone(),
        route_params: params.clone(),
        secrets: secrets.clone().into_iter().collect(),
        stdin,
        timeout_ms: 10_000,
        logs: Some(rig_runtime_core::session_logs::session_log_store().clone()),
        session_id,
        agent_root,
        data_dir: Some(state.data_dir.clone()),
    })
    .await;

    let trigger_kind = matched_names.first().cloned().unwrap_or_default();
    let delivery = deliver_trigger_prompts(
        &state.registry,
        DeliverPromptsArgs {
            home,
            triggers: rig_runtime_core::triggers::catalog::TriggersFile { triggers },
            provider_id: provider.id.clone(),
            matched_kind_names: matched_names,
            route_params: params,
            agent,
            render_ctx,
            resolved,
        },
    )
    .await;

    if delivery.status == 403 {
        return (
            StatusCode::FORBIDDEN,
            "the session is not this trigger's to reach\n",
        )
            .into_response();
    }
    if delivery.status == 409 {
        rig_runtime_core::analytics::record_trigger(
            &provider.id,
            &trigger_kind,
            rig_core::analytics::event::AnalyticsResult::Failure,
            rig_core::analytics::event::AnalyticsErrorCategory::Internal,
        );
        return (StatusCode::CONFLICT, "session is not running\n").into_response();
    }
    if delivery.status == 500 {
        rig_runtime_core::analytics::record_trigger(
            &provider.id,
            &trigger_kind,
            rig_core::analytics::event::AnalyticsResult::Failure,
            rig_core::analytics::event::AnalyticsErrorCategory::Internal,
        );
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "a trigger's prompt cannot be read\n",
        )
            .into_response();
    }
    if delivery.status == 503 {
        // The runtime is draining for a restart. Answer retryably so the
        // sender re-delivers instead of treating the turn as accepted.
        rig_runtime_core::analytics::record_trigger(
            &provider.id,
            &trigger_kind,
            rig_core::analytics::event::AnalyticsResult::Failure,
            rig_core::analytics::event::AnalyticsErrorCategory::Timeout,
        );
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "runtime is restarting; retry\n",
        )
            .into_response();
    }
    rig_runtime_core::analytics::record_trigger(
        &provider.id,
        &trigger_kind,
        rig_core::analytics::event::AnalyticsResult::Success,
        rig_core::analytics::event::AnalyticsErrorCategory::None,
    );
    axum::Json(json!({"ok": true, "session": delivery.session.and_then(|s| s.name)}))
        .into_response()
}

/// Whether a token a trigger request carries may own the session it creates:
/// bound to no session, allowed to create sessions, and admitting `agent`.
fn admit_trigger_caller(token: &Token, agent: &str) -> Result<(), (StatusCode, &'static str)> {
    if token.session_id.is_some()
        || !(token.is_administrative() || token.allows(scope::SESSION_CREATE))
    {
        return Err((StatusCode::FORBIDDEN, "token cannot create sessions\n"));
    }
    if !token.admits_agent(agent) {
        return Err((
            StatusCode::FORBIDDEN,
            "token cannot create sessions of this agent\n",
        ));
    }
    Ok(())
}

/// What a webhook may fetch for its agent. The provider secret is in the
/// agent's layer, so the layer must be found before the request is
/// authenticated: a root runtime then uses only an image already in its
/// store (no pull, no catalog build) unless the request carries a runtime
/// token, which fetches what a session that token creates would.
fn webhook_fetch(caller: Option<&Token>) -> rig_runtime_core::backends::Fetch {
    use rig_runtime_core::backends::Fetch;
    if !rig_runtime_core::session_ns::runtime_is_root() {
        return Fetch::Any;
    }
    match caller {
        None => Fetch::StoreOnly,
        Some(token) if token.is_administrative() => Fetch::Any,
        Some(token) => Fetch::for_tenants(&rig_runtime_core::session_origin::session_tenants(
            token.jti.as_deref(),
            token.creator_token().as_deref(),
            None,
        )),
    }
}

async fn resolve_agent_home(
    state: &AppState,
    agent: &str,
    fetch: rig_runtime_core::backends::Fetch,
) -> Result<String, ()> {
    // Fast path: the local DB already has a materialized image with the trigger
    // catalog — no network, and deterministic across redeploys.
    if let Ok(db) = open_rig_db(&state.data_dir) {
        if let Some(home) = find_agent_materialize_path(&db, agent, &state.data_dir.join("store")) {
            let home = home.to_string_lossy().into_owned();
            if read_trigger_providers(&home).is_some() {
                return Ok(home);
            }
        }
    }
    // Slow path: pull (or reuse) a fresh image, then record it.
    match state.registry.resolve_agent_materialize(agent, fetch).await {
        Ok(home) => Ok(home),
        Err(err) => {
            tracing::warn!("webhook agent {agent} resolve failed: {err}");
            Err(())
        }
    }
}

fn lower_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, value) in headers {
        // The session-env header is a secret and is consumed only to seed the
        // session record; do not expose it to triggers, handlers, or templates.
        if name.as_str().eq_ignore_ascii_case(SESSION_ENV_HEADER) {
            continue;
        }
        if let Ok(value) = value.to_str() {
            out.insert(name.as_str().to_ascii_lowercase(), value.to_string());
        }
    }
    out
}

fn parse_query(raw: Option<&str>) -> Vec<(String, String)> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) => (percent_decode(key), percent_decode(value)),
            None => (percent_decode(pair), String::new()),
        })
        .collect()
}

fn query_object(query: &[(String, String)]) -> Value {
    let map: serde_json::Map<String, Value> = query
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn parses_session_env_object() {
        let mut headers = HeaderMap::new();
        headers.insert(
            SESSION_ENV_HEADER,
            HeaderValue::from_static(r#"{"GITLAB_TOKEN":"pat","BRAVE_API_KEY":"b"}"#),
        );
        let env = session_env_from_headers(&headers);
        assert_eq!(env.get("GITLAB_TOKEN").map(String::as_str), Some("pat"));
        assert_eq!(env.get("BRAVE_API_KEY").map(String::as_str), Some("b"));
    }

    #[test]
    fn ignores_missing_or_invalid_session_env() {
        assert!(session_env_from_headers(&HeaderMap::new()).is_empty());
        let mut headers = HeaderMap::new();
        headers.insert(SESSION_ENV_HEADER, HeaderValue::from_static("not json"));
        assert!(session_env_from_headers(&headers).is_empty());
    }

    #[test]
    fn parses_the_request_query_as_utf8_with_a_literal_plus() {
        // The webhook query keeps a `+` as written — only a form body reads it
        // as a space — and a UTF-8 escape decodes to the character escaped.
        let query = parse_query(Some("name=ren%C3%A9e&expr=a+b&enc=a%2Bb&flag"));
        assert_eq!(
            query,
            vec![
                ("name".to_string(), "renée".to_string()),
                ("expr".to_string(), "a+b".to_string()),
                ("enc".to_string(), "a+b".to_string()),
                ("flag".to_string(), String::new()),
            ]
        );
    }

    fn child(agents: &[&str], scopes: &[&str]) -> Token {
        Token {
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
            jti: Some("j1".into()),
            agents: Some(agents.iter().map(|s| s.to_string()).collect()),
            ..Token::default()
        }
    }

    #[test]
    fn a_trigger_caller_must_create_sessions_of_the_agent() {
        let developer = child(&["agency-developer"], &[scope::SESSION_CREATE, scope::ACP]);
        assert!(admit_trigger_caller(&developer, "agency-developer").is_ok());
        assert_eq!(
            admit_trigger_caller(&developer, "agency-reviewer").map_err(|e| e.0),
            Err(StatusCode::FORBIDDEN)
        );
        let reader = child(&["agency-developer"], &[scope::ACP]);
        assert_eq!(
            admit_trigger_caller(&reader, "agency-developer").map_err(|e| e.0),
            Err(StatusCode::FORBIDDEN)
        );
        let bound = Token {
            session_id: Some("s1".into()),
            ..child(&["agency-developer"], &[scope::SESSION_CREATE])
        };
        assert!(admit_trigger_caller(&bound, "agency-developer").is_err());
        assert!(admit_trigger_caller(&Token::administrative(), "agency-reviewer").is_ok());
    }

    #[test]
    fn strips_session_env_from_render_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(SESSION_ENV_HEADER, HeaderValue::from_static("{}"));
        headers.insert("x-gitlab-token", HeaderValue::from_static("t"));
        let lowered = lower_headers(&headers);
        assert!(!lowered.contains_key(SESSION_ENV_HEADER));
        assert_eq!(lowered.get("x-gitlab-token").map(String::as_str), Some("t"));
    }

    /// A pulled agent whose provider signs `<x-time>.<body>` and dedups on the
    /// signature, with its secret in the layer.
    fn seed_signed_agent(dir: &std::path::Path) {
        use rig_core::core::card::ArtifactCard;
        use rig_core::core::image_ref::ImageKind;
        use rig_core::registry::local_images::{record_pulled_image, PulledImage};

        let layer = dir.join("store/nix/store/signed-materialize");
        std::fs::create_dir_all(layer.join("triggers")).expect("layer");
        for (name, text) in [
            (
                "trigger-providers.json",
                r#"{"providers":{"signed":{"id":"signed","auth":{"env":"SIGNED_SECRET","header":null,"hmac":{"header":"x-sig","algorithm":"sha256","prefix":"sha256=","message":"{{headers.x-time}}.{{body}}","timestamp":{"header":"x-time","toleranceSeconds":300}}},"routes":[{"path":"webhooks/signed"}],"kinds":{"event":{"match":{},"dedup":{"header":"x-sig","payload":null},"respond":null}}}}}"#,
            ),
            (
                "triggers.json",
                r#"{"triggers":[{"name":"t","provider":"signed","kind":"event","prompt":"triggers/t.md","handler":null,"session":"{{payload.id}}"}]}"#,
            ),
            ("triggers/t.md", "{{body}}"),
            (
                "secretspec.toml",
                "[project]\nname = \"x\"\nrevision = \"1.0\"\n[profiles.default]\nSIGNED_SECRET = { description = \"s\", required = true }\n[profiles.development]\nSIGNED_SECRET = { description = \"s\", required = false }\n",
            ),
            (".env", "SIGNED_SECRET=s3cret\n"),
        ] {
            std::fs::write(layer.join(name), text).expect("layer file");
        }
        let mut db = open_rig_db(dir).expect("db");
        record_pulled_image(
            &mut db,
            &PulledImage {
                image: "https://127.0.0.1:1/agents/signed/tags/latest".into(),
                card: ArtifactCard {
                    kind: ImageKind::Agent,
                    name: "signed".into(),
                    tag: "latest".into(),
                    ..Default::default()
                },
                store_path: None,
                materialize_store_path: Some("/nix/store/signed-materialize".into()),
            },
        )
        .expect("image");
    }

    fn signed_request(
        secret: &str,
        signed_at: i64,
        body: &str,
    ) -> axum::http::Request<axum::body::Body> {
        let signature = rig_core::core::digest::hmac_sha256_hex(
            secret.as_bytes(),
            format!("{signed_at}.{body}").as_bytes(),
        );
        axum::http::Request::builder()
            .method("POST")
            .uri("/v1/agents/signed/webhooks/signed")
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-Time", signed_at.to_string())
            .header("X-Sig", format!("sha256={signature}"))
            .body(axum::body::Body::from(body.to_string()))
            .expect("request")
    }

    #[tokio::test]
    async fn damaged_triggers_fail_the_request_and_a_retry_still_counts() {
        use crate::test_support::{call_raw, tempdir, test_state};

        let dir = tempdir().expect("temp dir");
        let state = test_state(dir.path());
        seed_signed_agent(dir.path());
        let file = dir
            .path()
            .join("store/nix/store/signed-materialize/triggers.json");
        let triggers = std::fs::read(&file).expect("triggers");
        std::fs::write(&file, &triggers[1..]).expect("damage");
        let now = chrono::Utc::now().timestamp();
        let request = |secret| signed_request(secret, now, r#"{"id":"c1"}"#);

        let (status, _) = call_raw(state.clone(), request("wrong")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, text) = call_raw(state.clone(), request("s3cret")).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{text}");

        // The refused request was not recorded as seen.
        std::fs::write(&file, &triggers).expect("repair");
        let (status, text) = call_raw(state.clone(), request("s3cret")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{text}");
        assert_eq!(state.registry.list().expect("list").len(), 1);
    }

    #[tokio::test]
    async fn only_a_fresh_signed_request_reaches_a_session_and_only_once() {
        use crate::test_support::{call_raw, tempdir, test_state};

        let dir = tempdir().expect("temp dir");
        let state = test_state(dir.path());
        seed_signed_agent(dir.path());
        let body = r#"{"id":"c1"}"#;
        let now = chrono::Utc::now().timestamp();

        let mut tampered = signed_request("s3cret", now, body);
        *tampered.body_mut() = axum::body::Body::from(r#"{"id":"c2"}"#);
        let mut redated = signed_request("s3cret", now - 600, body);
        redated
            .headers_mut()
            .insert("X-Time", HeaderValue::from(now));
        let mut unsigned = signed_request("s3cret", now, body);
        unsigned.headers_mut().remove("X-Sig");
        for (what, request) in [
            ("bad signature", signed_request("wrong", now, body)),
            ("tampered body", tampered),
            ("stale", signed_request("s3cret", now - 600, body)),
            ("redated replay", redated),
            ("unsigned", unsigned),
        ] {
            let (status, _) = call_raw(state.clone(), request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{what}");
            assert!(state.registry.list().expect("list").is_empty(), "{what}");
        }

        // The fixture has no session root to start, so the accepted request
        // ends in 409; what counts is that it got as far as a session.
        let (status, text) = call_raw(state.clone(), signed_request("s3cret", now, body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{text}");
        let sessions = state.registry.list().expect("list");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name.as_deref(), Some("signed-c1"));

        let (status, _) = call_raw(state.clone(), signed_request("s3cret", now, body)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "replay");
        assert_eq!(state.registry.list().expect("list").len(), 1);
    }
}

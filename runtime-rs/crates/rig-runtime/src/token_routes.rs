//! `/v1/tokens`: JWT runtime tokens, their children and their secret bags,
//! next to the opaque durable tokens a runner login holds.
//!
//! The routes sit outside the administrative layer: a JWT may list, show and
//! revoke itself and its descendants, mint children with `tokens:mint`, and
//! write bags with `secrets:write`. [`rig_runtime_core::token_bags`] decides;
//! this module maps HTTP onto it. No response carries a secret value.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use rig_runtime_core::token_bags::{MintRequest, TokenError};
use rig_runtime_core::tokens::Token;
use serde::Deserialize;
use serde_json::json;

use crate::AppState;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/tokens", get(list).post(mint))
        .route("/tokens/{id}", get(show).delete(revoke))
        .route(
            "/tokens/{id}/secrets/{name}",
            put(set_secret).delete(unset_secret),
        )
}

fn error(err: TokenError) -> Response {
    let status = match &err {
        TokenError::Forbidden(_) => StatusCode::FORBIDDEN,
        TokenError::Invalid(_) => StatusCode::BAD_REQUEST,
        TokenError::NotFound(_) => StatusCode::NOT_FOUND,
        TokenError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "error": err.message() }))).into_response()
}

/// The caller and what kind of credential it holds (`admin`, `jwt`,
/// `opaque`); `None` answers 401.
fn caller(state: &AppState, headers: &HeaderMap) -> Option<(Token, &'static str)> {
    let token = crate::auth::authenticate(state, headers)?;
    let kind = if token.is_administrative() {
        "admin"
    } else if token.jti.is_some() {
        "jwt"
    } else {
        "opaque"
    };
    Some((token, kind))
}

fn no_jwt() -> Response {
    error(TokenError::Internal(rig_core::core::error::RigError::new(
        "this runtime does not issue JWT tokens",
    )))
}

fn opaque_view(id: String, entry: rig_runtime_core::tokens::DurableEntry) -> serde_json::Value {
    json!({
        "id": id,
        "kind": "opaque",
        "label": entry.label,
        "scopes": entry.scopes,
        "createdAt": entry.created_at,
        "expiresAt": entry.expires_at,
    })
}

/// `GET /v1/tokens`: the administrator sees every durable token (opaque and
/// JWT); a JWT sees itself and its descendants. Secret names, never values.
async fn list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (token, kind) = match caller(&state, &headers) {
        Some(caller) => caller,
        None => return crate::reject::unauthorized(),
    };
    if kind == "opaque" {
        return crate::reject::unauthorized();
    }
    let mut tokens: Vec<serde_json::Value> = Vec::new();
    if kind == "admin" {
        tokens.extend(
            state
                .tokens
                .durable_tokens()
                .into_iter()
                .map(|(id, entry)| opaque_view(id, entry)),
        );
    }
    if let Some(bags) = state.tokens.jwt() {
        tokens.extend(
            bags.list(&token)
                .into_iter()
                .map(|view| serde_json::to_value(view).expect("json")),
        );
    }
    Json(json!({ "tokens": tokens })).into_response()
}

/// `GET /v1/tokens/{id}`.
async fn show(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (token, kind) = match caller(&state, &headers) {
        Some(caller) => caller,
        None => return crate::reject::unauthorized(),
    };
    if let Some(bags) = state.tokens.jwt().filter(|bags| bags.contains(&id)) {
        return match bags.show(&token, &id) {
            Ok(view) => Json(view).into_response(),
            Err(err) => error(err),
        };
    }
    if kind == "admin" {
        let matches: Vec<_> = state
            .tokens
            .durable_tokens()
            .into_iter()
            .filter(|(durable, _)| id.len() >= 8 && durable.starts_with(&id))
            .collect();
        if let [(durable, entry)] = matches.as_slice() {
            return Json(opaque_view(durable.clone(), entry.clone())).into_response();
        }
    }
    error(TokenError::NotFound(format!("no token {id}")))
}

/// `POST /v1/tokens`: mint. The administrator mints anything; a JWT with
/// `tokens:mint` mints a child no wider than itself. The token is in this
/// response and nowhere else. With `replaces` (administrator only) the new
/// token also takes over the old one's sessions: `replaced: { id, sessions }`.
async fn mint(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<MintRequest>>,
) -> Response {
    let (token, _) = match caller(&state, &headers) {
        Some(caller) => caller,
        None => return crate::reject::unauthorized(),
    };
    let Some(bags) = state.tokens.jwt() else {
        return no_jwt();
    };
    let request = body.map(|Json(body)| body).unwrap_or_default();
    // The keys log in as the new token at once, the home follows below.
    let _handing_over = match request.replaces {
        Some(_) => Some(crate::homes::HANDING_OVER.write().await),
        None => None,
    };
    match bags.mint(&token, request) {
        Ok(minted) => {
            // The minter always sees what it minted: a child descends from
            // it, and the administrator sees everything.
            let view = bags.show(&token, &minted.jti);
            let mut body = match view {
                Ok(view) => serde_json::to_value(view).expect("json"),
                Err(_) => json!({ "id": minted.jti }),
            };
            body["token"] = json!(minted.token);
            if let Some(old) = &minted.replaced {
                // The replaced token's sessions move first, so retiring its
                // descendants' below never reaches them.
                let moved = hand_over(&state, old, &minted.jti).await;
                crate::ssh_server::recheck_logins();
                let descendants: Vec<String> = minted
                    .revoked
                    .iter()
                    .filter(|jti| *jti != old)
                    .cloned()
                    .collect();
                let retired = if descendants.is_empty() {
                    Vec::new()
                } else {
                    retire_sessions(&state, &descendants, None).await
                };
                body["replaced"] = json!({
                    "id": old,
                    "sessions": moved,
                    "retired": retired,
                });
            }
            (StatusCode::CREATED, Json(body)).into_response()
        }
        Err(err) => error(err),
    }
}

/// Move the sessions the replaced token `old` owned to `new`, so a client
/// whose token was rotated keeps its threads. Returns how many moved; a store
/// failure is logged and counts none.
async fn hand_over(state: &AppState, old: &str, new: &str) -> usize {
    match state.registry.transfer_token_sessions(old, new).await {
        Ok(ids) => ids.len(),
        Err(err) => {
            tracing::warn!(
                "token {new} replaces {old}: sessions not moved: {}",
                err.message
            );
            0
        }
    }
}

/// `DELETE /v1/tokens/{id}`: revoke a JWT with its descendants, or (the
/// administrator only) an opaque durable token by id prefix. Any token also
/// revokes itself by its own id, the first 16 hex characters (or more) of the
/// SHA-256 of its secret: what `rig runner rm` computes for a runner login,
/// opaque or JWT, without asking the runner for its `jti`.
///
/// The sessions the revoked tokens created are retired
/// ([`retire_sessions`]); the answer names them:
/// `{ "revoked": [ids], "sessions": [ids] }`.
async fn revoke(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (token, kind) = match caller(&state, &headers) {
        Some(caller) => caller,
        None => return crate::reject::unauthorized(),
    };
    let own_hash = crate::auth::presented_credential(&headers)
        .map(|presented| rig_runtime_core::tokens::durable_id(&presented))
        .filter(|hash| id.len() >= 16 && hash.starts_with(&id.to_ascii_lowercase()));
    let jwt_target = match state.tokens.jwt() {
        Some(bags) if bags.contains(&id) => Some(id.clone()),
        _ if own_hash.is_some() => token.jti.clone(),
        _ => None,
    };
    if let (Some(bags), Some(jti)) = (state.tokens.jwt(), jwt_target) {
        return match bags.revoke(&token, &jti) {
            Ok(revoked) => {
                let sessions = retire_sessions(&state, &revoked, None).await;
                Json(json!({ "revoked": revoked, "sessions": sessions })).into_response()
            }
            Err(err) => error(err),
        };
    }
    let prefix = match (&own_hash, kind) {
        (Some(hash), _) => hash.clone(),
        (None, "admin") => id.clone(),
        (None, _) => return error(TokenError::NotFound(format!("no token {id}"))),
    };
    match state.tokens.revoke_durable(&prefix) {
        Ok(Some(revoked)) => {
            let sessions = retire_sessions(&state, &[], Some(&revoked)).await;
            Json(json!({ "revoked": [revoked], "sessions": sessions })).into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            format!("no single token matches '{id}'\n"),
        )
            .into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")).into_response(),
    }
}

/// Retire the sessions revoked credentials created (JWTs `jtis`, or the
/// opaque token `opaque_id`): drop their copy of the bag, stop them and
/// archive them ([`rig_runtime_core::sessions::SessionRegistry::retire`]),
/// and revoke the session tokens minted for them. A revoked credential's
/// work is over; the files stay for an administrator. Returns their ids.
pub(crate) async fn retire_sessions(
    state: &AppState,
    jtis: &[String],
    opaque_id: Option<&str>,
) -> Vec<String> {
    crate::ssh_server::recheck_logins();
    let ids = match state.registry.sessions_created_by(jtis, opaque_id) {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(
                "cannot list the sessions of a revoked token: {}",
                err.message
            );
            return Vec::new();
        }
    };
    for id in &ids {
        if let Err(err) = state.registry.retire(id).await {
            tracing::warn!("session {id}: cannot retire it: {}", err.message);
        }
        state.tokens.revoke_session(id);
    }
    ids
}

#[derive(Deserialize)]
struct SecretBody {
    value: String,
}

/// `PUT /v1/tokens/{id}/secrets/{name}` `{ "value": "…" }`.
async fn set_secret(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, name)): Path<(String, String)>,
    Json(body): Json<SecretBody>,
) -> Response {
    let (token, _) = match caller(&state, &headers) {
        Some(caller) => caller,
        None => return crate::reject::unauthorized(),
    };
    let Some(bags) = state.tokens.jwt() else {
        return no_jwt();
    };
    match bags.set_secret(&token, &id, &name, &body.value) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => error(err),
    }
}

/// `DELETE /v1/tokens/{id}/secrets/{name}`.
async fn unset_secret(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, name)): Path<(String, String)>,
) -> Response {
    let (token, _) = match caller(&state, &headers) {
        Some(caller) => caller,
        None => return crate::reject::unauthorized(),
    };
    let Some(bags) = state.tokens.jwt() else {
        return no_jwt();
    };
    match bags.unset_secret(&token, &id, &name) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => error(TokenError::NotFound(format!("token {id} has no {name}"))),
        Err(err) => error(err),
    }
}

/// A JWT's bag as a session receives it: `None` for any other credential.
pub(crate) fn session_bag(
    state: &AppState,
    token: &Token,
) -> Result<Option<rig_runtime_core::session::SessionBag>, rig_core::core::error::RigError> {
    state.tokens.session_bag(token)
}

/// How often one token's request re-resolves every session it created, on a
/// route that names none (`/v1/acp`).
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);

fn last_sweep() -> &'static Mutex<HashMap<String, Instant>> {
    static LAST: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    LAST.get_or_init(Default::default)
}

/// Which sessions a request reaches: the one in `/v1/sessions/{id}/…`, or all
/// of the token's on the ACP transport.
enum Reach {
    Session(String),
    Sweep,
}

fn reach(path: &str) -> Option<Reach> {
    if let Some(rest) = path.strip_prefix("/v1/sessions/") {
        let id = rest.split('/').next().unwrap_or("");
        if !id.is_empty() && id != "by-name" && id != "import" {
            return Some(Reach::Session(id.to_string()));
        }
        return None;
    }
    (path == "/v1/acp" || path.starts_with("/v1/acp/")).then_some(Reach::Sweep)
}

/// Middleware: a request that carries the JWT a session was created with
/// re-resolves that session's bag and reseals the stored copy, before the
/// request runs (so a resume or a prompt sees it). Runs for every route; it
/// does nothing unless the credential is a JWT with a bag.
pub(crate) async fn refresh_bags(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let presented = crate::auth::presented_credential(request.headers()).or_else(|| {
        request
            .uri()
            .query()
            .and_then(crate::auth::query_credential)
            .map(str::to_string)
    });
    let target = presented
        .filter(|raw| rig_runtime_core::jwt::looks_like_jwt(raw))
        .and_then(|raw| reach(request.uri().path()).map(|reach| (raw, reach)));
    if let Some((raw, reach)) = target {
        let state = state.clone();
        let _ = tokio::task::spawn_blocking(move || refresh(&state, &raw, reach)).await;
    }
    next.run(request).await
}

/// Reseal one session (id or name) with the bag of the JWT `raw`, when that
/// JWT created it: what a `/v1/sessions/{id}/…` request does, for a route that
/// names the session elsewhere (a trigger's `session` query).
pub(crate) fn refresh_session_bag(state: &AppState, raw: &str, session: &str) {
    if rig_runtime_core::jwt::looks_like_jwt(raw) {
        refresh(state, raw, Reach::Session(session.to_string()));
    }
}

fn refresh(state: &AppState, raw: &str, reach: Reach) {
    let Some(token) = state.tokens.validate(raw) else {
        return;
    };
    let Some(jti) = token.jti.clone() else {
        return;
    };
    let ids = match reach {
        Reach::Session(id) => match state.registry.resolve(&id) {
            Ok(Some(session)) if session.token_jti.as_deref() == Some(jti.as_str()) => {
                vec![session.id]
            }
            _ => return,
        },
        Reach::Sweep => {
            {
                let mut last = last_sweep().lock().expect("sweep clock");
                let now = Instant::now();
                if last
                    .get(&jti)
                    .is_some_and(|at| now.duration_since(*at) < SWEEP_INTERVAL)
                {
                    return;
                }
                last.insert(jti.clone(), now);
            }
            state.registry.sessions_of_token(&jti).unwrap_or_default()
        }
    };
    if ids.is_empty() {
        return;
    }
    let values: BTreeMap<String, String> = match session_bag(state, &token) {
        Ok(Some(bag)) => bag.values,
        _ => return,
    };
    for id in ids {
        if let Err(err) = state.registry.refresh_bag(&id, &jti, &values) {
            tracing::warn!("session {id}: cannot reseal its token bag: {}", err.message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        call, connect_token, delete, get, mint_jwt, post, seed_owned, test_state,
    };
    use axum::http::StatusCode;
    use rig_runtime_core::session::SessionStatus;
    use serde_json::json;

    #[test]
    fn requests_reach_the_session_they_name() {
        assert!(
            matches!(reach("/v1/sessions/abc/prompt"), Some(Reach::Session(id)) if id == "abc")
        );
        assert!(matches!(reach("/v1/sessions/abc"), Some(Reach::Session(id)) if id == "abc"));
        assert!(reach("/v1/sessions/by-name/x").is_none());
        assert!(reach("/v1/sessions").is_none());
        assert!(matches!(reach("/v1/acp"), Some(Reach::Sweep)));
        assert!(reach("/v1/tokens").is_none());
    }

    /// Revoking a token stops and archives the sessions it and its
    /// descendants created, and drops their copy of the bag; other sessions
    /// keep running. The same holds for an opaque token.
    #[tokio::test]
    async fn revoking_a_token_retires_the_sessions_it_created() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (token, jti) =
            mint_jwt(&state, json!({"scopes": ["session:create", "tokens:mint"]})).await;
        let (status, child) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some(&token),
                r#"{"scopes":["session:create"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{child}");
        let child_jti = child["id"].as_str().unwrap().to_string();
        let bag = |jti: &str| {
            Some(rig_runtime_core::session::SessionBag {
                jti: jti.to_string(),
                values: [("GITLAB_TOKEN".to_string(), "glpat-x".to_string())].into(),
            })
        };
        let parents = seed_owned(&state, dir.path(), bag(&jti), None, SessionStatus::Stopped);
        let childs = seed_owned(
            &state,
            dir.path(),
            bag(&child_jti),
            None,
            SessionStatus::Stopped,
        );
        let admins = seed_owned(&state, dir.path(), None, None, SessionStatus::Stopped);

        let (status, answer) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{jti}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let mut retired: Vec<&str> = answer["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        retired.sort();
        let mut expected = vec![parents.as_str(), childs.as_str()];
        expected.sort();
        assert_eq!(retired, expected);
        for id in [&parents, &childs] {
            let record = state.registry.get(id).unwrap().unwrap();
            assert_eq!(record.status, SessionStatus::Archived, "{id}");
            assert!(record.bag.is_empty(), "the bag copy goes");
            assert!(record.token_jti.is_some(), "who created it stays");
        }
        assert_eq!(
            state.registry.get(&admins).unwrap().unwrap().status,
            SessionStatus::Stopped
        );

        // An opaque token: the administrator revokes it by id.
        let connect = connect_token(&state).await;
        let id = rig_runtime_core::tokens::token_id(&connect);
        let its = seed_owned(
            &state,
            dir.path(),
            None,
            Some(id.clone()),
            SessionStatus::Stopped,
        );
        let (status, answer) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{id}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["sessions"], json!([its]));
        assert_eq!(
            state.registry.get(&its).unwrap().unwrap().status,
            SessionStatus::Archived
        );
    }

    /// `rig runner rm` names its login by the hash prefix of the secret: a
    /// JWT or an opaque token revokes itself that way, and no other token.
    #[tokio::test]
    async fn a_token_revokes_itself_by_its_own_id() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (jwt, jti) = mint_jwt(&state, json!({"scopes": ["acp"]})).await;
        let own = rig_runtime_core::tokens::token_id(&jwt);
        let (status, answer) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{own}"), Some(&jwt)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["revoked"], json!([jti]));
        assert!(state.tokens.validate(&jwt).is_none());

        let first = connect_token(&state).await;
        let second = connect_token(&state).await;
        let (status, _) = call(
            state.clone(),
            delete(
                &format!("/v1/tokens/{}", rig_runtime_core::tokens::token_id(&second)),
                Some(&first),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "not its own");
        assert!(state.tokens.validate(&second).is_some());
        let (status, _) = call(
            state.clone(),
            delete(
                &format!("/v1/tokens/{}", rig_runtime_core::tokens::token_id(&first)),
                Some(&first),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(state.tokens.validate(&first).is_none());
    }

    /// Replacing a live token is not a revocation of its work: its sessions
    /// move to the new token and keep their status. Tokens it minted are
    /// revoked with it, and their sessions retired as on any revocation.
    #[tokio::test]
    async fn a_replacement_keeps_the_old_tokens_sessions_and_retires_its_childrens() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (old, jti) = mint_jwt(
            &state,
            json!({"scopes": ["acp", "session:create", "tokens:mint"]}),
        )
        .await;
        let (status, child) = call(
            state.clone(),
            post("/v1/tokens", Some(&old), r#"{"scopes":["session:create"]}"#),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{child}");
        let child_jti = child["id"].as_str().unwrap().to_string();
        let bag = |jti: &str| {
            Some(rig_runtime_core::session::SessionBag {
                jti: jti.to_string(),
                values: Default::default(),
            })
        };
        let olds = seed_owned(&state, dir.path(), bag(&jti), None, SessionStatus::Stopped);
        let childs = seed_owned(
            &state,
            dir.path(),
            bag(&child_jti),
            None,
            SessionStatus::Stopped,
        );

        let (status, answer) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some("global-token"),
                &json!({ "scopes": ["acp", "session:create"], "replaces": old }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
        assert_eq!(
            answer["replaced"],
            json!({ "id": jti, "sessions": 1, "retired": [childs] })
        );
        let kept = state.registry.get(&olds).unwrap().unwrap();
        assert_eq!(kept.status, SessionStatus::Stopped, "not retired");
        assert_eq!(kept.token_jti.as_deref(), answer["id"].as_str());
        let retired = state.registry.get(&childs).unwrap().unwrap();
        assert_eq!(retired.status, SessionStatus::Archived);
        assert!(state.tokens.validate(&old).is_none());
    }

    /// A box re-mints T3's token when it stops validating: the replacement
    /// owns the sessions the old one created, so the editor's threads load.
    #[tokio::test]
    async fn a_replacement_token_owns_the_sessions_of_the_one_it_replaces() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let mint = |body: serde_json::Value, bearer: &'static str| {
            post("/v1/tokens", Some(bearer), &body.to_string())
        };
        let scopes = json!(["acp", "session:create", "upload"]);
        let (status, first) = call(
            state.clone(),
            mint(
                json!({ "label": "t3 on box", "scopes": scopes }),
                "global-token",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        let old = first["token"].as_str().unwrap().to_string();
        let old_id = first["id"].as_str().unwrap().to_string();
        let (status, created) = call(
            state.clone(),
            post("/v1/sessions", Some(&old), r#"{"agent":"deepwriter"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let session = created["id"].as_str().unwrap().to_string();
        let (status, _) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{old_id}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Only the administrator replaces a token.
        let (status, child) = call(
            state.clone(),
            mint(
                json!({ "scopes": ["tokens:mint", "acp", "session:create"] }),
                "global-token",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let minter = child["token"].as_str().unwrap().to_string();
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some(&minter),
                &json!({ "scopes": ["acp"], "replaces": old }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, second) = call(
            state.clone(),
            mint(
                json!({ "label": "t3 on box", "scopes": scopes, "replaces": old }),
                "global-token",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{second}");
        assert_eq!(
            second["replaced"],
            json!({ "id": old_id, "sessions": 1, "retired": [] })
        );
        let new = second["token"].as_str().unwrap().to_string();
        let new_id = second["id"].as_str().unwrap().to_string();
        // Revoking retired the session; the replacement owns it as it is,
        // archived, and a resume or `session/load` brings it back.
        let record = state.registry.get(&session).unwrap().unwrap();
        assert_eq!(record.token_jti.as_deref(), Some(new_id.as_str()));
        assert_eq!(record.status, SessionStatus::Archived);
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{session}"), Some(&new)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{session}"), Some(&old)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

//! Token-scoped session data and file routes.
//!
//! `GET /v1/sessions/{id}/context`, the workdir file listing and preview, the
//! upload route and the git status/diff routes. They are mounted at the root
//! outside the global bearer layer and authorized per request by
//! [`session_data_auth`]: the administrative credential, or a session-scoped
//! token carrying `context`, `git` or `acp` (or `upload` for `POST`) bound to
//! the requested session. The group carries the permissive CORS layer the
//! direct-mode embed needs, answering `OPTIONS` before auth and stamping the
//! allow headers on every response.

use std::path::PathBuf;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use rig_core::core::error::RigError;
use rig_runtime_core::session::SessionRecord;
use rig_runtime_core::tokens::scope;
use serde::Deserialize;
use serde_json::json;

use crate::auth::{authenticate, query_credential};
use crate::reject::{self, bad_request, internal, not_found};
use crate::AppState;

/// The `_rig/session_context` payload: `GET /v1/sessions/{id}/context` and the
/// ACP `_rig/session_context` notification both answer this object. Secret-looking
/// context values are redacted; no secret value ever leaves the host. `None`
/// when the session has no filesystem.
pub(crate) fn session_context_payload(session: &SessionRecord) -> Option<serde_json::Value> {
    let fs = session.fs.as_ref()?;
    let context =
        rig_runtime_core::session_context::read_session_context(std::path::Path::new(&fs.home_dir));
    Some(json!({
        "sessionId": session.id,
        "agent": session.agent,
        "backend": session.backend,
        "status": session.status.as_str(),
        "workdir": fs.workdir_host_path,
        "base": fs.root_store_path,
        "context": rig_runtime_core::session_context::redact_secrets(&context),
    }))
}

/// `GET /v1/sessions/{id}/context` — the merged session context plus the
/// agent/backend/status/workdir/base metadata, redacted by
/// [`session_context_payload`].
async fn session_context_route(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let session = match state.registry.resolve(&id) {
        Ok(Some(session)) => session,
        Ok(None) => return not_found("session", &id),
        Err(err) => return internal(err),
    };
    let Some(payload) = session_context_payload(&session) else {
        return (
            StatusCode::CONFLICT,
            format!("session {} has no filesystem\n", session.id),
        )
            .into_response();
    };
    Json(payload).into_response()
}

/// `GET /v1/sessions/{id}/files[?root=1]` — the workdir tree, or the virtual
/// agent filesystem rooted at `/` when `root` is set. Loaded on demand: a large
/// repository must not bloat every session load.
#[derive(Deserialize, Default)]
struct FilesQuery {
    #[serde(default)]
    root: Option<String>,
}

async fn session_files_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<FilesQuery>,
) -> Response {
    let Some(fs) = session_fs(&state, &id) else {
        return not_found("session", &id);
    };
    let limit = rig_runtime_core::session_git::MAX_SESSION_PATHS;
    let root = query
        .root
        .as_deref()
        .is_some_and(|value| value == "1" || value == "true");
    let files = if root {
        tokio::task::spawn_blocking(move || {
            let workdir = rig_runtime_core::session_fs::held_workdir(&fs).ok()?;
            Some(rig_runtime_core::session_files::root_files(
                std::path::Path::new(&fs.home_dir),
                workdir.path(),
                fs.guest_workdir(),
                limit,
            ))
        })
        .await
        .map(Option::unwrap_or_default)
    } else if fs.is_home_mapped() {
        return mapped_refusal();
    } else {
        let user = match rig_runtime_core::session_ns::session_identity(&fs) {
            Ok(user) => user,
            Err(err) => return internal(err),
        };
        let workdir = PathBuf::from(fs.workdir_host_path);
        tokio::task::spawn_blocking(move || {
            rig_runtime_core::session_git::workdir_files(&workdir, user, limit)
        })
        .await
    };
    match files {
        Ok(files) => {
            let truncated = files.len() >= limit;
            Json(json!({ "files": files, "truncated": truncated })).into_response()
        }
        Err(err) => internal(RigError::new(format!("file listing task failed: {err}"))),
    }
}

#[derive(Deserialize, Default)]
struct FileQuery {
    #[serde(default)]
    path: String,
}

/// Largest upload the runtime accepts. Sized for screenshots and logs; a
/// repository does not arrive one file at a time.
fn max_upload_bytes() -> usize {
    rig_core::core::env::var("RIG_MAX_UPLOAD_BYTES")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(25 * 1024 * 1024)
}

/// `POST /v1/sessions/{id}/files?path=…` — write a file under `$HOME/uploads/`.
///
/// Uploads stay out of the workdir, so an editor attachment never becomes part of
/// a commit and never shows up in `git status`. The response carries the guest
/// path, which is what the agent should reference.
async fn session_upload_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<FileQuery>,
    body: axum::body::Bytes,
) -> Response {
    if query.path.trim().is_empty() {
        return bad_request("missing file path");
    }
    let Some(fs) = session_fs(&state, &id) else {
        return not_found("session", &id);
    };
    let limit = max_upload_bytes();
    if body.len() > limit {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("upload is {} bytes, the limit is {limit}\n", body.len()),
        )
            .into_response();
    }
    let path = query.path.clone();
    let home = PathBuf::from(&fs.home_dir);
    let bytes = body.to_vec();
    let written = tokio::task::spawn_blocking(move || {
        let guest = rig_runtime_core::session_files::write_upload(&home, &path, &bytes)?;
        Ok::<_, RigError>((guest, bytes.len()))
    })
    .await;
    match written {
        Ok(Ok((path, size))) => (
            StatusCode::CREATED,
            Json(json!({ "sessionId": id, "path": path, "size": size })),
        )
            .into_response(),
        Ok(Err(err)) => bad_request(&err.to_string()),
        Err(err) => internal(RigError::new(format!("upload task failed: {err}"))),
    }
}

/// `GET /v1/sessions/{id}/file?path=home/agent/...` — a text preview from the
/// virtual agent filesystem. Paths outside the home or workdir are rejected.
async fn session_file_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<FileQuery>,
) -> Response {
    let Some(fs) = session_fs(&state, &id) else {
        return not_found("session", &id);
    };
    if query.path.trim().is_empty() {
        return bad_request("missing file path");
    }
    match tokio::task::spawn_blocking(move || {
        let workdir = rig_runtime_core::session_fs::held_workdir(&fs)?;
        rig_runtime_core::session_files::read_file(
            std::path::Path::new(&fs.home_dir),
            workdir.path(),
            fs.guest_workdir(),
            &query.path,
        )
    })
    .await
    {
        Ok(Ok(preview)) => Json(preview).into_response(),
        Ok(Err(err)) => bad_request(&err.to_string()),
        Err(err) => internal(RigError::new(format!("file read task failed: {err}"))),
    }
}

/// `GET /v1/sessions/{id}/git/status` — porcelain status over the workdir.
async fn session_git_status_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    let (workdir, user) = match session_git_target(&state, &id) {
        Ok(Some(target)) => target,
        Ok(None) => return not_found("session", &id),
        Err(err) if err.message == MAPPED_REFUSAL => return mapped_refusal(),
        Err(err) => return internal(err),
    };
    match tokio::task::spawn_blocking(move || {
        rig_runtime_core::session_git::git_status(&workdir, user)
    })
    .await
    {
        Ok(Ok(status)) => Json(status).into_response(),
        Ok(Err(err)) => internal(err),
        Err(err) => internal(RigError::new(format!("git status task failed: {err}"))),
    }
}

#[derive(Deserialize)]
struct GitDiffQuery {
    path: Option<String>,
}

/// `GET /v1/sessions/{id}/git/diff?path=` — working tree vs `HEAD`, untracked
/// files listed.
async fn session_git_diff_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    axum::extract::Query(query): axum::extract::Query<GitDiffQuery>,
) -> Response {
    let (workdir, user) = match session_git_target(&state, &id) {
        Ok(Some(target)) => target,
        Ok(None) => return not_found("session", &id),
        Err(err) if err.message == MAPPED_REFUSAL => return mapped_refusal(),
        Err(err) => return internal(err),
    };
    let path = query.path.filter(|path| !path.trim().is_empty());
    match tokio::task::spawn_blocking(move || {
        rig_runtime_core::session_git::git_diff(&workdir, user, path.as_deref())
    })
    .await
    {
        Ok(Ok(diff)) => Json(diff).into_response(),
        Ok(Err(err)) => internal(err),
        Err(err) => internal(RigError::new(format!("git diff task failed: {err}"))),
    }
}

/// Why git does not run on a home-mapped workdir: it is the home
/// session's worktree, which that session changes at will, and git runs on a
/// workdir by path.
const MAPPED_REFUSAL: &str =
    "this session works in its owner's home, which shows its files and git state";

fn mapped_refusal() -> Response {
    (StatusCode::CONFLICT, format!("{MAPPED_REFUSAL}\n")).into_response()
}

/// The session's workdir and the user git runs as there.
type GitTarget = (PathBuf, Option<rig_runtime_core::session_ns::Identity>);

fn session_git_target(state: &AppState, id: &str) -> Result<Option<GitTarget>, RigError> {
    let Some(fs) = session_fs(state, id) else {
        return Ok(None);
    };
    if fs.is_home_mapped() {
        return Err(RigError::new(MAPPED_REFUSAL));
    }
    let user = rig_runtime_core::session_ns::session_identity(&fs)?;
    Ok(Some((PathBuf::from(fs.workdir_host_path), user)))
}

fn session_fs(state: &AppState, id: &str) -> Option<rig_runtime_core::session_fs::SessionFs> {
    state
        .registry
        .resolve(id)
        .ok()
        .flatten()
        .and_then(|session| session.fs)
}

/// Auth for the session data routes: either the global bearer/cookie, or a
/// session-scoped token that carries `context`, `git`, or `acp` and matches the
/// requested session.
async fn session_data_auth(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    // Decoded as the handlers' `Path` decodes it: the check must resolve the
    // session the handler then serves (`%72eviewer` is `reviewer`).
    let id = rig_core::core::url::percent_decode(
        request
            .uri()
            .path()
            .strip_prefix("/v1/sessions/")
            .and_then(|rest| rest.split('/').next())
            .unwrap_or(""),
    );
    if id.is_empty() {
        return reject::unauthorized();
    }
    // Header/cookie first, then the query fallback the direct-mode embed uses.
    let presented = query_credential(request.uri().query().unwrap_or("")).map(str::to_string);
    let token = match authenticate(&state, request.headers()) {
        Some(token) => Some(token),
        None => presented.and_then(|raw| state.tokens.validate(&raw)),
    };
    let Some(token) = token else {
        return reject::unauthorized();
    };
    // Reading needs a read scope; writing an upload needs its own, so a token
    // handed to a file viewer cannot deposit files.
    let required: &[&str] = if request.method() == axum::http::Method::POST {
        &[scope::UPLOAD]
    } else {
        &[scope::CONTEXT, scope::GIT, scope::ACP]
    };
    if !token.allows_any(required) {
        return reject::unauthorized();
    }
    // The path names a session by id or name; a token reaches the session it
    // is bound to or the ones it created (`Token::reaches_session`).
    if !token.is_administrative() {
        let reached = state
            .registry
            .resolve(&id)
            .ok()
            .flatten()
            .is_some_and(|session| token.reaches_session(&session));
        if !reached {
            return reject::unauthorized();
        }
    }
    next.run(request).await
}

/// Permissive CORS for the token-scoped session data routes.
///
/// These routes are authenticated by a per-session bearer token, so a wildcard
/// origin cannot leak another tenant's data. The chat element lives on a host
/// page (e.g. `localhost:8081`) and reads the runtime (e.g. `127.0.0.1:7443`)
/// cross-origin; without this the browser blocks the `Authorization` preflight.
async fn cors_any_origin(request: axum::extract::Request, next: Next) -> Response {
    use axum::http::Method;
    if request.method() == Method::OPTIONS {
        let mut response = StatusCode::NO_CONTENT.into_response();
        apply_cors_headers(response.headers_mut());
        return response;
    }
    let mut response = next.run(request).await;
    apply_cors_headers(response.headers_mut());
    response
}

fn apply_cors_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        axum::http::HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        axum::http::HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        axum::http::HeaderValue::from_static("authorization, content-type"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        axum::http::HeaderValue::from_static("86400"),
    );
}

/// The token-scoped session data routes: mounted outside the global bearer
/// layer and authorized per request by [`session_data_auth`].
pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/v1/sessions/{id}/context", get(session_context_route))
        .route(
            "/v1/sessions/{id}/files",
            get(session_files_route)
                .post(session_upload_route)
                // The default 2 MiB body limit is smaller than a screenshot.
                .layer(axum::extract::DefaultBodyLimit::max(max_upload_bytes())),
        )
        .route("/v1/sessions/{id}/file", get(session_file_route))
        .route(
            "/v1/sessions/{id}/git/status",
            get(session_git_status_route),
        )
        .route("/v1/sessions/{id}/git/diff", get(session_git_diff_route))
        .route_layer(middleware::from_fn_with_state(state, session_data_auth))
        // The direct-mode embed runs on another origin and fetches these
        // routes with a session token straight from the browser, so answer the
        // preflight before auth and stamp the allow headers on every response.
        .layer(middleware::from_fn(cors_any_origin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        call, get, git_available, init_repo, post, sandboxed_git_available, seed_session_with_fs,
        test_state, upload_request,
    };
    use axum::http::StatusCode;
    use rig_runtime_core::tokens::TokenSpec;
    use serde_json::json;

    #[tokio::test]
    async fn context_route_is_token_scoped_and_redacts_secrets() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("context.json"),
            r#"{"projectId":7,"gitlabToken":"glpat-secret"}"#,
        )
        .unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        // No credential is rejected.
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/context"), None),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // The global bearer sees the context, with secrets redacted.
        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/context"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sessionId"], id);
        assert_eq!(body["context"]["projectId"], json!(7));
        assert_eq!(body["context"]["gitlabToken"], json!("[redacted]"));

        // A token without a data scope is rejected.
        let read = state
            .tokens
            .mint(TokenSpec::session(&id, &["read"], 60_000));
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/context?access_token={}", read.token),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // A context-scoped token for this session is accepted.
        let scoped = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::CONTEXT], 60_000));
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/context?access_token={}", scoped.token),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn session_data_route_rejects_a_cross_session_token() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);
        let other = state.tokens.mint(TokenSpec::session(
            "someone-else",
            &[scope::CONTEXT],
            60_000,
        ));
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/context?access_token={}", other.token),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn scope_matrix_against_routes() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        // Data routes accept context, git, or acp; session creation does not.
        let allowed_on_data = [scope::CONTEXT, scope::GIT, scope::ACP];
        for granted in [
            scope::ACP,
            scope::CONTEXT,
            scope::GIT,
            scope::UPLOAD,
            scope::SESSION_CREATE,
            scope::WEB,
        ] {
            let minted = state
                .tokens
                .mint(TokenSpec::session(&id, &[granted], 60_000));
            let expected = if allowed_on_data.contains(&granted) {
                StatusCode::OK
            } else {
                StatusCode::UNAUTHORIZED
            };
            let (status, _) = call(
                state.clone(),
                get(
                    &format!("/v1/sessions/{id}/context?access_token={}", minted.token),
                    None,
                ),
            )
            .await;
            assert_eq!(status, expected, "context route with scope {granted}");

            // The administrative API is never reachable with a session token,
            // whatever it was minted with.
            let (status, _) = call(state.clone(), post("/v1/gc", Some(&minted.token), "")).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "admin route with scope {granted}"
            );
            // The listing `rig shell .` reads answers to `acp` alone, with the
            // one session the token is bound to.
            let (status, body) =
                call(state.clone(), get("/v1/sessions", Some(&minted.token))).await;
            if granted == scope::ACP {
                assert_eq!(status, StatusCode::OK);
                assert_eq!(body["sessions"][0]["id"], id.as_str());
                assert_eq!(body["sessions"].as_array().map(Vec::len), Some(1));
            } else {
                assert_eq!(
                    status,
                    StatusCode::UNAUTHORIZED,
                    "list with scope {granted}"
                );
            }
        }

        // The administrative token still reaches both.
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/context"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(state, get("/v1/sessions", Some("global-token"))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn git_routes_read_the_workdir() {
        if !sandboxed_git_available() {
            return;
        }
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        init_repo(&workdir);
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/git/status"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["clean"], json!(true));

        std::fs::write(workdir.join("new.txt"), "x\n").unwrap();
        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/git/status"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["clean"], json!(false));
        assert!(body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == json!("new.txt")));

        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/git/diff"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["untracked"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "new.txt"));
    }

    #[tokio::test]
    async fn files_route_lists_the_workdir() {
        if !git_available() {
            return;
        }
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        init_repo(&workdir);
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/files"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let files = body["files"].as_array().unwrap();
        assert!(files.iter().any(|f| f == "tracked.txt"));
        assert!(files
            .iter()
            .all(|f| !f.as_str().unwrap_or("").starts_with(".git/")));

        std::fs::write(workdir.join("later.txt"), "x\n").unwrap();
        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/files"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "later.txt"));
    }

    #[tokio::test]
    async fn files_route_lists_the_agent_root_and_previews_files() {
        if !git_available() {
            return;
        }
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".config/app")).unwrap();
        std::fs::write(home.join(".config/app/settings.json"), "{\"ok\":true}\n").unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        init_repo(&workdir);
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/files?root=1"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let files = body["files"].as_array().unwrap();
        assert!(files
            .iter()
            .any(|f| f == "home/agent/.config/app/settings.json"));
        assert!(files.iter().any(|f| f == "home/agent/workdir/tracked.txt"));

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/file?path=home/agent/workdir/tracked.txt"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["content"], json!("one\n"));
        assert_eq!(body["binary"], json!(false));

        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/file?path=/etc/passwd"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// A session created for an editor lists and previews its workdir at the
    /// client path, which is where the editor will open the file.
    #[tokio::test]
    async fn files_route_follows_the_guest_workdir() {
        if !git_available() {
            return;
        }
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        init_repo(&workdir);
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        // Repoint the session at a client path the way a create request does.
        let store = rig_runtime_core::store::SessionStore::open(dir.path()).expect("store");
        let mut record = store.get(&id).expect("get").expect("record");
        let mut fs = record.fs.clone().expect("fs");
        fs.guest_workdir = "/home/dev/project".to_string();
        record.fs = Some(fs);
        store.upsert(&record).expect("upsert");

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/files?root=1"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let files = body["files"].as_array().unwrap();
        assert!(
            files.iter().any(|f| f == "home/dev/project/tracked.txt"),
            "{files:?}"
        );
        assert!(!files.iter().any(|f| f == "home/agent/workdir/tracked.txt"));

        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/file?path=home/dev/project/tracked.txt"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["content"], json!("one\n"));
    }

    #[tokio::test]
    async fn an_upload_lands_in_the_home_and_is_listed() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let (status, body) = call(
            state.clone(),
            upload_request(
                &format!("/v1/sessions/{id}/files?path=shots/hi.png"),
                "global-token",
                b"\x89PNG binary".to_vec(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["path"], json!("/home/agent/uploads/shots/hi.png"));
        assert_eq!(body["size"], json!(11));
        assert_eq!(
            std::fs::read(home.join("uploads/shots/hi.png")).unwrap(),
            b"\x89PNG binary"
        );
        // Uploads never touch the workdir.
        assert!(!workdir.join("shots").exists());

        // The virtual root lists it for the Files tab.
        let (status, body) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/files?root=1"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let files = body["files"].as_array().unwrap();
        assert!(
            files.iter().any(|f| f == "home/agent/uploads/shots/hi.png"),
            "{files:?}"
        );
    }

    #[tokio::test]
    async fn an_upload_needs_the_upload_scope() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let reader = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::CONTEXT], 60_000));
        let (status, _) = call(
            state.clone(),
            upload_request(
                &format!("/v1/sessions/{id}/files?path=a.txt"),
                &reader.token,
                b"hi".to_vec(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a reader cannot upload");

        let uploader = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::UPLOAD], 60_000));
        let (status, _) = call(
            state.clone(),
            upload_request(
                &format!("/v1/sessions/{id}/files?path=a.txt"),
                &uploader.token,
                b"hi".to_vec(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);

        // The uploader cannot read files back with that scope alone.
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/{id}/context?access_token={}", uploader.token),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn an_upload_refuses_escapes_and_oversized_bodies() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        for path in ["../escape.txt", ".ssh/id", "a//b"] {
            let (status, _) = call(
                state.clone(),
                upload_request(
                    &format!("/v1/sessions/{id}/files?path={path}"),
                    "global-token",
                    b"x".to_vec(),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        }
        assert!(!dir.path().join("escape.txt").exists());

        let oversized = vec![0u8; max_upload_bytes() + 1];
        let (status, _) = call(
            state.clone(),
            upload_request(
                &format!("/v1/sessions/{id}/files?path=big.bin"),
                "global-token",
                oversized,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }
}

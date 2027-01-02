//! Session overlay export and import.
//!
//! `POST /v1/sessions/{id}/export` streams a session's plain overlay parts, and
//! `POST /v1/sessions/import` forks a new session from such a stream. Both are
//! administrative: the parts carry the session's environment. Relative paths:
//! the entry point nests this group under `/v1`.

use std::collections::BTreeMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use axum::Router;
use rig_core::core::error::RigError;
use rig_core::session_wire::SessionView;
use serde::Deserialize;
use serde_json::json;

use crate::reject::{bad_request_or_not_found, internal};
use crate::spool::{self, SpoolError};
use crate::AppState;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ExportBody {
    /// Snapshot without waiting for the running turn.
    #[serde(default)]
    now: bool,
}

/// `POST /v1/sessions/{id}/export` — the session's overlay as a plain parts
/// stream (`application/x-tar`). Administrative only: it carries the
/// session's secrets, which the CLI encrypts before anything touches disk.
async fn export_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let body: ExportBody = if body.is_empty() {
        ExportBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response()
            }
        }
    };
    // The overlay leaves out any env value shaped like a token of this
    // runtime, whether it still validates or has expired or been revoked.
    let tokens = state.tokens.clone();
    let credential = move |value: &str| tokens.looks_issued_here(value);
    let export = match state
        .registry
        .export_overlay(&id, body.now, credential)
        .await
    {
        Ok(export) => export,
        Err(err) => return bad_request_or_not_found(err),
    };
    let file = match tokio::fs::File::open(&export.path).await {
        Ok(file) => file,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("cannot read the overlay: {e}") })),
            )
                .into_response()
        }
    };
    let length = file.metadata().await.map(|m| m.len()).ok();
    // The export (and its snapshot directory) lives as long as the stream.
    let stream = futures_util::stream::unfold((file, export), |(mut file, export)| async move {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 256 * 1024];
        match file.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((
                    Ok::<_, std::io::Error>(axum::body::Bytes::from(buf)),
                    (file, export),
                ))
            }
            Err(e) => Some((Err(e), (file, export))),
        }
    });
    let mut response = Response::new(axum::body::Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/x-tar"),
    );
    if let Some(length) = length {
        headers.insert(axum::http::header::CONTENT_LENGTH, length.into());
    }
    response
}

/// The media type of a sealed overlay file, as `rig session export` writes it.
const SEALED_OVERLAY_MEDIA_TYPE: &str = "application/vnd.oci.image.layout.v1+tar";

#[derive(Deserialize, Default)]
struct ImportQuery {
    name: Option<String>,
    backend: Option<String>,
}

/// `POST /v1/sessions/import` — start a new session from a plain overlay parts
/// stream: the inverse of `export`. Administrative only, because the parts
/// carry the session's env. The body is spooled to the data volume, then the
/// fork answers `201` with the `creating` record and settles in the background.
async fn import_session(
    State(state): State<AppState>,
    Query(query): Query<ImportQuery>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Response {
    let spool = match spool::spool(&state.registry, body).await {
        Ok(path) => path,
        Err(SpoolError::Unavailable(err)) => return internal(err),
        Err(SpoolError::Broken(e)) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("the overlay upload broke: {e}\n"),
            )
                .into_response();
        }
    };
    // Per-session env the caller adds on top of the overlay's, in the same
    // JSON-object header shape trigger ingress uses.
    let env: BTreeMap<String, String> = headers
        .get("x-rig-session-env")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default();
    let options = rig_runtime_core::session_overlay::ForkOptions {
        name: query.name.filter(|n| !n.is_empty()),
        env,
        backend: query.backend.filter(|b| !b.is_empty()),
    };
    // A sealed overlay (`--to @this-runner`) is opened with the runner's own
    // key; plain parts come from a CLI that already decrypted them.
    let sealed = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with(SEALED_OVERLAY_MEDIA_TYPE));
    let parts = if sealed {
        let registry = state.registry.clone();
        let from = spool.clone();
        let opened = tokio::task::spawn_blocking(move || {
            let to = registry.import_spool()?;
            let identity = registry.identity().age_identity()?;
            let file = std::fs::File::create(&to)
                .map_err(|e| RigError::new(format!("cannot write {}: {e}", to.display())))?;
            let result = rig_core::oci::overlay::unseal(&from, &[identity], file);
            if result.is_err() {
                let _ = std::fs::remove_file(&to);
            }
            result.map(|_| to)
        })
        .await
        .map_err(|e| RigError::new(format!("the decryption task failed: {e}")))
        .and_then(|r| r);
        let _ = tokio::fs::remove_file(&spool).await;
        match opened {
            Ok(path) => path,
            Err(err) => return bad_request_or_not_found(err),
        }
    } else {
        spool
    };
    let forked = state.registry.fork_overlay(parts.clone(), options).await;
    let _ = tokio::fs::remove_file(&parts).await;
    match forked {
        // The administrative import route answers the record directly.
        Ok(record) => (StatusCode::CREATED, Json(SessionView::from(record))).into_response(),
        Err(err) => bad_request_or_not_found(err),
    }
}

/// The overlay export and import routes, both administrative (bearer-guarded);
/// the import also lifts the body limit because an overlay is a tar stream.
/// Relative paths: the entry point nests this group under `/v1`.
pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/sessions/{id}/export", post(export_session))
        .route(
            "/sessions/import",
            post(import_session).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route_layer(middleware::from_fn_with_state(
            state,
            crate::auth::require_bearer,
        ))
}

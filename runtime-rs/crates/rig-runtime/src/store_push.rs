//! Closure push: how `rig run <workspace-agent>@runner` gets an image the
//! runner cannot build.
//!
//! `POST /v1/store/missing` answers which of a closure's store paths
//! `$RIG_DATA_DIR/store` lacks. `POST /v1/images` takes an image file
//! ([`rig_core::oci::archive`]) that carries only those layers, unpacks each
//! one through the same NAR-hash check an archive import does, and records the
//! card in this runner's inventory, so `name#sha256:…` resolves offline here.
//! Both need `store:write` (or the administrative token), unbound to a session.

use std::path::PathBuf;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rig_runtime_core::tokens::scope;
use serde::Deserialize;
use serde_json::json;

use crate::AppState;

/// At most this many paths per question: a closure is hundreds, not millions.
const MAX_PATHS: usize = 20_000;

fn allowed(state: &AppState, headers: &HeaderMap) -> bool {
    uploader(state, headers).is_some()
}

/// Who may push: `Some(tenant)` (`operator` for the administrative token),
/// the name an upload is recorded under ([`upload_key`]).
///
/// [`upload_key`]: rig_core::registry::local_images::upload_key
fn uploader(state: &AppState, headers: &HeaderMap) -> Option<String> {
    crate::auth::authenticate(state, headers)
        .filter(|token| crate::auth::allows_unbound_scope(token, scope::STORE_WRITE))
        .map(|token| token.tenant().unwrap_or_else(|| "operator".to_string()))
}

#[derive(Deserialize)]
pub(crate) struct MissingBody {
    paths: Vec<String>,
}

/// `POST /v1/store/missing { paths }` → `{ missing }`, in the order asked.
pub(crate) async fn missing(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<MissingBody>,
) -> Response {
    if !allowed(&state, &headers) {
        return crate::reject::unauthorized();
    }
    if body.paths.len() > MAX_PATHS {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": format!("at most {MAX_PATHS} paths per request") })),
        )
            .into_response();
    }
    let store = state.data_dir.join("store");
    let mut missing = Vec::new();
    for path in body.paths {
        if !is_store_path(&path) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("{path} is not a store path") })),
            )
                .into_response();
        }
        let have = rig_core::registry::local_images::realized_store_path(&store, &path).exists();
        if !have {
            missing.push(path);
        }
    }
    Json(json!({ "missing": missing })).into_response()
}

/// `/nix/store/<32 base32 chars>-<name>`, one segment, nothing to walk out of.
fn is_store_path(path: &str) -> bool {
    let Some(base) = path.strip_prefix("/nix/store/") else {
        return false;
    };
    let (hash, name) = base.split_at_checked(32).unwrap_or(("", ""));
    hash.len() == 32
        && hash.bytes().all(|b| b.is_ascii_alphanumeric())
        && name.starts_with('-')
        && name.len() > 1
        && !name.contains('/')
        && name != "-."
        && name != "-.."
}

/// `POST /v1/images` with an image file body (`application/vnd.oci.image.layout.v1+tar`).
pub(crate) async fn import(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let Some(tenant) = uploader(&state, &headers) else {
        return crate::reject::unauthorized();
    };
    let spool = match crate::spool::spool(&state.registry, body).await {
        Ok(path) => path,
        Err(crate::spool::SpoolError::Unavailable(err)) => return crate::reject::internal(err),
        Err(crate::spool::SpoolError::Broken(e)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("the image upload broke: {e}") })),
            )
                .into_response();
        }
    };
    let data_dir = state.data_dir.clone();
    let from = spool.clone();
    // The import installs into the shared store and records the image after:
    // no GC pass runs in between.
    let _store = rig_runtime_core::gc::store_lock().read().await;
    let imported = tokio::task::spawn_blocking(move || install(&data_dir, &from, &tenant))
        .await
        .map_err(|e| rig_core::core::error::RigError::new(format!("the import task failed: {e}")))
        .and_then(|r| r);
    let _ = tokio::fs::remove_file(&spool).await;
    match imported {
        Ok(body) => (StatusCode::CREATED, Json(body)).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.message })),
        )
            .into_response(),
    }
}

/// Unpack the upload into the shared store (every present path must hold
/// what the upload names: [`rig_core::registry::store_trust`]) and record it
/// under `tenant`'s own key, so it never answers a registry ref, and gets no
/// operator-listed host variables ([`rig_runtime_core::session_secrets`]).
fn install(
    data_dir: &std::path::Path,
    file: &PathBuf,
    tenant: &str,
) -> Result<serde_json::Value, rig_core::core::error::RigError> {
    use rig_core::core::error::RigError;
    use rig_core::registry::local_images::{open_rig_db, record_uploaded_image, PulledImage};
    let system = rig_nix::system::host_nix_system().map_err(|e| RigError::new(e.message))?;
    let input = std::fs::File::open(file)
        .map_err(|e| RigError::new(format!("cannot read the upload: {e}")))?;
    let staging = data_dir
        .join("tmp")
        .join(format!("image-{}", uuid::Uuid::new_v4()));
    let imported = rig_core::oci::import::import_partial_archive(
        std::io::BufReader::new(input),
        system.as_str(),
        &data_dir.join("store"),
        &staging,
    )?;
    let digest = imported.archive.manifest_digest();
    let card = imported.card.clone();
    let image = rig_core::registry::local_images::upload_key(tenant, &card.name, &card.tag);
    let mut db = open_rig_db(data_dir)?;
    record_uploaded_image(
        &mut db,
        &PulledImage {
            image: image.clone(),
            card: card.clone(),
            store_path: imported.config.store_path.clone(),
            materialize_store_path: imported.config.materialize_store_path.clone(),
        },
        tenant,
        &digest,
    )?;
    Ok(json!({
        "image": image,
        "address": format!("{}#{digest}", card.name),
        "digest": digest,
        "copied": imported.copied.len(),
        "skipped": imported.skipped,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{call, post, test_state};
    use rig_runtime_core::tokens::TokenSpec;

    #[test]
    fn only_plain_store_paths_are_asked_about() {
        assert!(is_store_path(
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-glibc-2.40"
        ));
        assert!(!is_store_path("/nix/store/../../etc/passwd"));
        assert!(!is_store_path(
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-a/b"
        ));
        assert!(!is_store_path("/etc/0123456789abcdfghijklmnpqrsvwxyz-x"));
        assert!(!is_store_path("/nix/store/short-x"));
    }

    #[tokio::test]
    async fn the_store_answers_what_it_lacks_to_store_writers_only() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let have = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-have";
        let lack = "/nix/store/zyxwvsrqpnmlkjihgfdcba9876543210-lack";
        std::fs::create_dir_all(rig_core::registry::local_images::realized_store_path(
            &dir.path().join("store"),
            have,
        ))
        .unwrap();
        let body = serde_json::json!({ "paths": [have, lack] }).to_string();
        let session = state
            .tokens
            .mint(TokenSpec::session("s1", &[scope::STORE_WRITE], 60_000));
        let (status, _) = call(
            state.clone(),
            post("/v1/store/missing", Some(&session.token), &body),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "a session-bound token pushes nothing"
        );
        let writer = state.tokens.mint(TokenSpec {
            session_id: None,
            scopes: vec![scope::STORE_WRITE.into()],
            ttl_ms: 60_000,
            one_time: false,
        });
        let (status, answer) = call(
            state.clone(),
            post("/v1/store/missing", Some(&writer.token), &body),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answer["missing"], serde_json::json!([lack]));
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/store/missing",
                Some("global-token"),
                r#"{"paths":["/nix/store/../../etc/passwd"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(state, post("/v1/images", Some(&session.token), "")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

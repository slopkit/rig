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
    crate::authenticate(state, headers).is_some_and(|token| {
        token.is_administrative()
            || (token.session_id.is_none() && token.allows(scope::STORE_WRITE))
    })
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
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    if !allowed(&state, &headers) {
        return crate::reject::unauthorized();
    }
    let spool = match state.registry.import_spool() {
        Ok(path) => path,
        Err(err) => return crate::internal(err),
    };
    let written = async {
        let mut file = tokio::fs::File::create(&spool).await?;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            file.write_all(&chunk.map_err(std::io::Error::other)?)
                .await?;
        }
        file.flush().await
    }
    .await;
    if let Err(e) = written {
        let _ = tokio::fs::remove_file(&spool).await;
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("the image upload broke: {e}") })),
        )
            .into_response();
    }
    let data_dir = state.data_dir.clone();
    let from = spool.clone();
    let imported = tokio::task::spawn_blocking(move || install(&data_dir, &from))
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

fn install(
    data_dir: &std::path::Path,
    file: &PathBuf,
) -> Result<serde_json::Value, rig_core::core::error::RigError> {
    use rig_core::core::error::RigError;
    use rig_core::registry::local_images::{open_rig_db, record_pulled_image, PulledImage};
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
    let image = if card.image.is_empty() {
        format!("{}:{}", card.name, card.tag)
    } else {
        card.image.clone()
    };
    let mut db = open_rig_db(data_dir)?;
    record_pulled_image(
        &mut db,
        &PulledImage {
            image: image.clone(),
            card: card.clone(),
            store_path: imported.config.store_path.clone(),
            materialize_store_path: imported.config.materialize_store_path.clone(),
        },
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
    use super::is_store_path;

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
}

//! Spooling a streamed request body onto the data volume.
//!
//! The overlay import (`POST /v1/sessions/import`) and the closure image
//! upload (`POST /v1/images`) both read a tar stream the runtime cannot hold in
//! memory. It lands in a spool file under the registry's import spool, is read
//! from there, and is removed when the body breaks mid-stream. Each caller keeps
//! its own error body: plain text for the overlay, JSON for the image upload.

use std::path::PathBuf;

use futures_util::StreamExt;
use rig_core::core::error::RigError;
use rig_runtime_core::sessions::SessionRegistry;
use tokio::io::AsyncWriteExt;

/// Why a body could not be spooled: the registry would not hand out a spool
/// file, or the stream broke while being drained.
pub(crate) enum SpoolError {
    Unavailable(RigError),
    Broken(std::io::Error),
}

/// Drain `body` into a fresh spool file and return its path. On a broken body
/// the partial file is removed before the error is returned.
pub(crate) async fn spool(
    registry: &SessionRegistry,
    body: axum::body::Body,
) -> Result<PathBuf, SpoolError> {
    let path = registry.import_spool().map_err(SpoolError::Unavailable)?;
    let written = async {
        let mut file = tokio::fs::File::create(&path).await?;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            file.write_all(&chunk.map_err(std::io::Error::other)?)
                .await?;
        }
        file.flush().await
    }
    .await;
    if let Err(err) = written {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(SpoolError::Broken(err));
    }
    Ok(path)
}

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::core::error::RigError;

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RuntimeLauncher {
    pub program: PathBuf,
    pub args: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ResolveConfig {
    pub env_bin: Option<PathBuf>,
    pub cwd: PathBuf,
    pub version: String,
    pub cache_dir: PathBuf,
    pub bun_available: bool,
}

pub fn artifact_name_for(os: &str, arch: &str) -> String {
    let os = match os {
        "macos" => "darwin",
        other => other,
    };
    let arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("rig-runtime-{os}-{arch}")
}

pub fn artifact_name() -> String {
    artifact_name_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Runtime artifacts are published gzipped (the Bun runtime is ~220 MB raw).
pub fn artifact_file_name() -> String {
    format!("{}.gz", artifact_name())
}

/// Runtime download base baked by `build.rs` from `RIG_RUNTIME_DOWNLOAD_URL`
/// (set by the MR pipeline). Empty for local/release builds.
pub const BAKED_RUNTIME_DOWNLOAD_URL: &str = env!("RIG_RUNTIME_DOWNLOAD_URL");

pub fn default_download_base(version: &str) -> String {
    if !BAKED_RUNTIME_DOWNLOAD_URL.is_empty() {
        return BAKED_RUNTIME_DOWNLOAD_URL.to_string();
    }
    format!(
        "https://gitlab.techtailors.net/api/v4/projects/slopkit%2Frig/packages/generic/rig/{version}"
    )
}

pub fn download_url(base: &str, _version: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), artifact_file_name())
}

pub async fn download(url: &str, dest: &Path) -> Result<(), RigError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
    }
    let client = crate::core::http::client(DOWNLOAD_TIMEOUT)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| RigError::new(format!("cannot download {url}: {e}")))?;
    if !response.status().is_success() {
        return Err(RigError::new(format!(
            "download {url} returned HTTP {}",
            response.status()
        )));
    }
    if let Some(len) = response.content_length() {
        if len > MAX_DOWNLOAD_BYTES {
            return Err(RigError::new(format!(
                "refusing to download {url}: {len} bytes exceeds {MAX_DOWNLOAD_BYTES}"
            )));
        }
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| RigError::new(format!("cannot read {url}: {e}")))?;
    // The published runtime artifact is gzip-compressed; decompress to the binary.
    let mut decoder = flate2::read::GzDecoder::new(bytes.as_ref());
    let mut binary = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut binary)
        .map_err(|e| RigError::new(format!("cannot gunzip {url}: {e}")))?;
    if binary.len() as u64 > MAX_DOWNLOAD_BYTES {
        return Err(RigError::new(format!(
            "refusing to write {url}: {} bytes exceeds {MAX_DOWNLOAD_BYTES}",
            binary.len()
        )));
    }
    // Before the write: `resolve` starts whatever is at `dest`.
    verify_sidecar(&client, url, &binary).await?;
    crate::core::atomic::write(dest, &binary)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", dest.display())))?;
    set_executable(dest)
}

fn set_executable(dest: &Path) -> Result<(), RigError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755)).map_err(|e| {
            RigError::new(format!("cannot make {} executable: {e}", dest.display()))
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = dest;
    }
    Ok(())
}

async fn verify_sidecar(
    client: &reqwest::Client,
    url: &str,
    binary: &[u8],
) -> Result<(), RigError> {
    let sidecar_url = format!("{url}.sha256");
    // What cannot be checked is not started.
    let refuse = |why: String| {
        RigError::with_hint(
            format!("refusing {url}: its checksum {sidecar_url} {why}"),
            "try again later, set RIG_RUNTIME_BIN to a runtime you trust, or RIG_RUNTIME_DOWNLOAD_URL to a place that has the `.sha256` file too",
        )
    };
    let response = client
        .get(&sidecar_url)
        .send()
        .await
        .map_err(|e| refuse(format!("cannot be fetched: {e}")))?;
    if !response.status().is_success() {
        return Err(refuse(format!("returned HTTP {}", response.status())));
    }
    let body = response
        .text()
        .await
        .map_err(|e| refuse(format!("cannot be read: {e}")))?;
    let expected = body.split_whitespace().next().unwrap_or("");
    if expected.is_empty() {
        return Err(refuse("is empty".into()));
    }
    verify_sha256(url, binary, expected)
}

pub fn resolve(cfg: &ResolveConfig) -> Result<RuntimeLauncher, RigError> {
    if let Some(bin) = &cfg.env_bin {
        return Ok(RuntimeLauncher {
            program: bin.clone(),
            args: vec![],
        });
    }
    let dev_server = cfg.cwd.join("runtime/src/server.ts");
    if cfg.bun_available && dev_server.exists() {
        return Ok(RuntimeLauncher {
            program: PathBuf::from("bun"),
            args: vec!["run".into(), dev_server.to_string_lossy().into_owned()],
        });
    }
    let cached = cfg.cache_dir.join(&cfg.version).join(artifact_name());
    if cached.exists() {
        return Ok(RuntimeLauncher {
            program: cached,
            args: vec![],
        });
    }
    Err(RigError::with_hint(
        format!("runtime binary {} is not cached", artifact_name()),
        "set RIG_RUNTIME_BIN, run from a checkout with bun, or `rig runtime start` to download it",
    ))
}

fn verify_sha256(what: &str, bytes: &[u8], expected_hex: &str) -> Result<(), RigError> {
    let actual = rig_core::core::digest::sha256_hex(bytes);
    if actual.eq_ignore_ascii_case(expected_hex.trim()) {
        Ok(())
    } else {
        Err(RigError::new(format!(
            "checksum mismatch for {what}: expected {expected_hex}, got {actual}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn names_artifact_per_os_arch() {
        let name = artifact_name_for("linux", "x86_64");
        assert_eq!(name, "rig-runtime-linux-x64");
        assert_eq!(
            artifact_name_for("linux", "aarch64"),
            "rig-runtime-linux-arm64"
        );
        assert_eq!(
            artifact_name_for("macos", "aarch64"),
            "rig-runtime-darwin-arm64"
        );
        assert_eq!(
            artifact_name_for("macos", "x86_64"),
            "rig-runtime-darwin-x64"
        );
    }

    #[test]
    fn env_override_wins() {
        let dir = std::env::temp_dir();
        let cfg = ResolveConfig {
            env_bin: Some(PathBuf::from("/opt/runtime")),
            cwd: dir.clone(),
            version: "1.0.0".into(),
            cache_dir: dir.join("cache"),
            bun_available: false,
        };
        let launcher = resolve(&cfg).expect("resolve");
        assert_eq!(launcher.program, PathBuf::from("/opt/runtime"));
        assert!(launcher.args.is_empty());
    }

    #[test]
    fn dev_checkout_prefers_bun() {
        let dir = std::env::temp_dir().join(format!("rig-dev-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("runtime/src")).unwrap();
        std::fs::write(dir.join("runtime/src/server.ts"), "// stub").unwrap();
        let cfg = ResolveConfig {
            env_bin: None,
            cwd: dir.clone(),
            version: "1.0.0".into(),
            cache_dir: dir.join("cache"),
            bun_available: true,
        };
        let launcher = resolve(&cfg).expect("resolve");
        assert_eq!(launcher.program, PathBuf::from("bun"));
        assert_eq!(launcher.args[0], "run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_binary_used_when_no_checkout() {
        let dir = std::env::temp_dir().join(format!("rig-cache-{}", std::process::id()));
        let cache = dir.join("runtime/1.0.0");
        std::fs::create_dir_all(&cache).unwrap();
        let bin = cache.join(artifact_name());
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        let cfg = ResolveConfig {
            env_bin: None,
            cwd: dir.join("empty"),
            version: "1.0.0".into(),
            cache_dir: dir.join("runtime"),
            bun_available: false,
        };
        let launcher = resolve(&cfg).expect("resolve");
        assert_eq!(launcher.program, bin);
        assert!(launcher.args.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_download_url_from_base() {
        let url = download_url("https://example.test/rig/1.0.0", "1.0.0");
        assert_eq!(
            url,
            format!("https://example.test/rig/1.0.0/{}", artifact_file_name())
        );
    }

    /// Serve one runtime artifact and an answer for its sidecar, and download it.
    fn download_with_sidecar(
        dest: &Path,
        status: axum::http::StatusCode,
        sidecar: String,
    ) -> Result<(), RigError> {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(b"hello").unwrap();
        let artifact = gz.finish().unwrap();
        crate::core::async_rt::block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/runtime.gz", listener.local_addr().unwrap());
            let app = axum::Router::new()
                .route(
                    "/runtime.gz",
                    axum::routing::get(move || async move { artifact }),
                )
                .route(
                    "/runtime.gz.sha256",
                    axum::routing::get(move || async move { (status, sidecar) }),
                );
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let result = download(&url, dest).await;
            server.abort();
            result
        })
    }

    #[test]
    fn a_download_that_fails_its_checksum_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("1.0.0").join(artifact_name());
        let ok = axum::http::StatusCode::OK;
        let err = download_with_sidecar(&dest, ok, "deadbeef  runtime".into()).unwrap_err();
        assert!(err.message.contains("checksum mismatch"), "{}", err.message);
        assert!(!dest.exists());

        let good = rig_core::core::digest::sha256_hex(b"hello");
        download_with_sidecar(&dest, ok, format!("{good}  runtime")).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
    }

    #[test]
    fn a_download_without_a_checksum_is_refused() {
        use axum::http::StatusCode;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("1.0.0").join(artifact_name());
        for (status, says) in [
            (StatusCode::NOT_FOUND, "404"),
            (StatusCode::BAD_GATEWAY, "502"),
            (StatusCode::OK, "empty"),
        ] {
            let err = download_with_sidecar(&dest, status, String::new()).unwrap_err();
            assert!(
                err.message.contains(says) && err.message.contains("runtime.gz.sha256"),
                "{}",
                err.message
            );
            assert!(err.hint.unwrap().contains("RIG_RUNTIME_BIN"));
            assert!(!dest.exists());
        }
    }

    #[test]
    fn verifies_sha256() {
        let good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(verify_sha256("blob", b"hello", good).is_ok());
        assert!(verify_sha256("blob", b"hello", "deadbeef").is_err());
    }
}

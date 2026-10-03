use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::core::error::RigError;

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeSource {
    EnvOverride,
    DevCheckout,
    Cache,
    Downloaded,
}

#[derive(Debug, Clone)]
pub struct RuntimeLauncher {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub source: RuntimeSource,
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

fn tmp_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().map(|n| n.to_owned()).unwrap_or_default();
    name.push(".tmp");
    dest.with_file_name(name)
}

pub async fn download(url: &str, dest: &Path) -> Result<(), RigError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
    }
    let client = reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(|e| RigError::new(format!("cannot build HTTP client: {e}")))?;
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
    let tmp = tmp_path(dest);
    std::fs::write(&tmp, &binary)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", tmp.display())))?;
    match std::fs::rename(&tmp, dest) {
        Ok(()) => {}
        Err(_) => {
            std::fs::copy(&tmp, dest)
                .map_err(|e| RigError::new(format!("cannot write {}: {e}", dest.display())))?;
            let _ = std::fs::remove_file(&tmp);
        }
    }
    set_executable(dest)?;
    verify_sidecar(&client, url, dest).await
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

async fn verify_sidecar(client: &reqwest::Client, url: &str, dest: &Path) -> Result<(), RigError> {
    let sidecar_url = format!("{url}.sha256");
    let response = match client.get(&sidecar_url).send().await {
        Ok(response) if response.status().is_success() => response,
        other => {
            if let Ok(response) = other {
                if response.status() != reqwest::StatusCode::NOT_FOUND {
                    eprintln!(
                        "rig: warning: sha256 sidecar {sidecar_url} returned HTTP {}; skipping verification",
                        response.status()
                    );
                    return Ok(());
                }
            }
            eprintln!("rig: warning: no sha256 sidecar at {sidecar_url}; skipping verification");
            return Ok(());
        }
    };
    let body = response
        .text()
        .await
        .map_err(|e| RigError::new(format!("cannot read {sidecar_url}: {e}")))?;
    let expected = body.split_whitespace().next().unwrap_or("");
    if expected.is_empty() {
        eprintln!("rig: warning: empty sha256 sidecar at {sidecar_url}; skipping verification");
        return Ok(());
    }
    verify_sha256(dest, expected)
}

pub fn resolve(cfg: &ResolveConfig) -> Result<RuntimeLauncher, RigError> {
    if let Some(bin) = &cfg.env_bin {
        return Ok(RuntimeLauncher {
            program: bin.clone(),
            args: vec![],
            source: RuntimeSource::EnvOverride,
        });
    }
    let dev_server = cfg.cwd.join("runtime/src/server.ts");
    if cfg.bun_available && dev_server.exists() {
        return Ok(RuntimeLauncher {
            program: PathBuf::from("bun"),
            args: vec!["run".into(), dev_server.to_string_lossy().into_owned()],
            source: RuntimeSource::DevCheckout,
        });
    }
    let cached = cfg.cache_dir.join(&cfg.version).join(artifact_name());
    if cached.exists() {
        return Ok(RuntimeLauncher {
            program: cached,
            args: vec![],
            source: RuntimeSource::Cache,
        });
    }
    Err(RigError::with_hint(
        format!("runtime binary {} is not cached", artifact_name()),
        "set RIG_RUNTIME_BIN, run from a checkout with bun, or `rig runtime start` to download it",
    ))
}

pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<(), RigError> {
    let bytes = std::fs::read(path)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", path.display())))?;
    let actual = hex::encode(Sha256::digest(&bytes));
    if actual.eq_ignore_ascii_case(expected_hex.trim()) {
        Ok(())
    } else {
        Err(RigError::new(format!(
            "checksum mismatch for {}: expected {expected_hex}, got {actual}",
            path.display()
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
        assert_eq!(launcher.source, RuntimeSource::EnvOverride);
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
        assert_eq!(launcher.source, RuntimeSource::DevCheckout);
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
        assert_eq!(launcher.source, RuntimeSource::Cache);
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

    #[test]
    fn verifies_sha256() {
        let dir = std::env::temp_dir().join(format!("rig-sha-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blob");
        std::fs::write(&path, b"hello").unwrap();
        let good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(verify_sha256(&path, good).is_ok());
        assert!(verify_sha256(&path, "deadbeef").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

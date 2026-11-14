//! The nix half of rig's outbound trust.
//!
//! `nix` uses libcurl, not rustls, so the anchors rig trusts for its own HTTP
//! requests have to be handed to the child as a file. This module collects the
//! PEM fragments (the environment overrides, then the platform trust store), joins
//! them into one bundle under rig's cache directory, and points a nix child at it.
//!
//! The fragments themselves are public because rig-core builds its rustls roots
//! from the same collection, so the anchors are gathered in one place. This crate
//! never parses a certificate; it reads and joins files.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// CA files read when no explicit bundle is configured. These cover the common
/// Linux distributions, macOS, and multi-user Nix installs; together they hold
/// both the public roots and any root a corporate install added.
const SYSTEM_CA_FILES: &[&str] = &[
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
    "/nix/var/nix/profiles/default/etc/ssl/certs/ca-bundle.crt",
];

/// Environment variables that name an extra CA bundle, in precedence order.
const CA_ENV_VARS: &[&str] = &["SSL_CERT_FILE", "NIX_SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS"];

/// Point a `nix` child process at a combined CA bundle unless the user set the
/// Nix-specific override. `nix` uses libcurl and does not see rustls' extra
/// roots; the bundle already folds in any `SSL_CERT_FILE`.
pub fn apply_nix_tls(command: &mut Command) {
    if env_first(&["NIX_SSL_CERT_FILE"]).is_some() {
        return;
    }
    if let Some(path) = nix_bundle_path() {
        command.env("NIX_SSL_CERT_FILE", path);
        command.env("SSL_CERT_FILE", path);
    }
}

/// The PEM fragments rig trusts, gathered once per process: the files named by
/// [`CA_ENV_VARS`], then the platform trust store. Fragments with no certificate
/// block are dropped.
pub fn pem_fragments() -> &'static [Vec<u8>] {
    static FRAGMENTS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    FRAGMENTS.get_or_init(collect_pem_fragments)
}

fn collect_pem_fragments() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for var in CA_ENV_VARS {
        if let Some(path) = env_first(&[var]) {
            push_file_pem(&mut out, Path::new(&path));
        }
    }
    for path in SYSTEM_CA_FILES {
        push_file_pem(&mut out, Path::new(path));
    }
    #[cfg(target_os = "macos")]
    collect_macos_keychains(&mut out);
    out.retain(|pem| pem_has_certificate(pem));
    out
}

fn push_file_pem(out: &mut Vec<Vec<u8>>, path: &Path) {
    if let Ok(bytes) = std::fs::read(path) {
        out.push(bytes);
    }
}

fn pem_has_certificate(bytes: &[u8]) -> bool {
    bytes
        .windows(b"-----BEGIN CERTIFICATE-----".len())
        .any(|window| window == b"-----BEGIN CERTIFICATE-----")
}

/// Corporate roots usually live in the System keychain; user-installed roots
/// live in the login keychain. `security` prints each certificate as PEM.
#[cfg(target_os = "macos")]
fn collect_macos_keychains(out: &mut Vec<Vec<u8>>) {
    let mut keychains = vec![
        "/System/Library/Keychains/SystemRootCertificates.keychain".to_string(),
        "/Library/Keychains/System.keychain".to_string(),
    ];
    if let Some(home) = env_first(&["HOME"]) {
        keychains.push(format!("{home}/Library/Keychains/login.keychain-db"));
    }
    for keychain in keychains {
        let output = match Command::new("/usr/bin/security")
            .args(["find-certificate", "-a", "-p", keychain.as_str()])
            .output()
        {
            Ok(output) if output.status.success() => output,
            _ => continue,
        };
        if pem_has_certificate(&output.stdout) {
            out.push(output.stdout);
        }
    }
}

/// A combined PEM bundle for `nix`, written once per process.
fn nix_bundle_path() -> Option<&'static Path> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        let sources = pem_fragments();
        if sources.is_empty() {
            return None;
        }
        let bundle = combine_pem(sources);
        let path = cache_dir().join("certs").join("ca-bundle.pem");
        write_atomic(&path, &bundle).ok()?;
        Some(path)
    })
    .as_deref()
}

/// Join PEM fragments with a trailing newline between them, so the result is a
/// valid concatenated bundle.
fn combine_pem(sources: &[Vec<u8>]) -> Vec<u8> {
    let mut bundle = Vec::new();
    for pem in sources {
        bundle.extend_from_slice(pem);
        if !pem.ends_with(b"\n") {
            bundle.push(b'\n');
        }
    }
    bundle
}

/// `$RIG_CACHE_DIR` → `$KIT_CACHE_DIR` → `$XDG_CACHE_HOME/rig` → `~/.cache/rig`.
///
/// The same directory rig's own paths resolve to, spelled here because this crate
/// takes no rig crate. A later change owns where the directory enters the spawn
/// and whether this memo is keyed by it.
fn cache_dir() -> PathBuf {
    cache_dir_from_env(|key| env_first(&[key]).map(PathBuf::from))
}

fn cache_dir_from_env(env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    if let Some(dir) = env("RIG_CACHE_DIR").or_else(|| env("KIT_CACHE_DIR")) {
        return dir;
    }
    match env("XDG_CACHE_HOME") {
        Some(xdg) => xdg.join("rig"),
        None => env("HOME")
            .unwrap_or_else(|| PathBuf::from("/"))
            .join(".cache")
            .join("rig"),
    }
}

/// Write `contents` to `path` through a sibling temp file and a rename, creating
/// parents, so a concurrent reader never sees a half-written bundle.
fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ca-bundle.pem".to_string());
    let tmp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
    let mut file = std::fs::File::create(&tmp)?;
    if let Err(err) = file.write_all(contents).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    drop(file);
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            Err(err)
        }
    }
}

/// Return the first key that is set to a non-empty value.
fn env_first(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_CERT: &[u8] = b"-----BEGIN CERTIFICATE-----\naGVsbG8=\n-----END CERTIFICATE-----\n";

    #[test]
    fn detects_certificate_blocks() {
        assert!(pem_has_certificate(ONE_CERT));
        assert!(!pem_has_certificate(b"not a certificate"));
        assert!(!pem_has_certificate(b""));
    }

    #[test]
    fn bundle_joins_fragments_with_newlines() {
        let sources = vec![
            ONE_CERT.to_vec(),
            b"-----BEGIN CERTIFICATE-----\naGk=\n-----END CERTIFICATE-----".to_vec(),
        ];
        let bundle = combine_pem(&sources);
        assert_eq!(
            bundle,
            b"-----BEGIN CERTIFICATE-----\naGVsbG8=\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\naGk=\n-----END CERTIFICATE-----\n".to_vec()
        );
        assert_eq!(
            bundle
                .windows(b"-----BEGIN CERTIFICATE-----".len())
                .filter(|window| *window == b"-----BEGIN CERTIFICATE-----")
                .count(),
            2
        );
    }

    #[test]
    fn cache_dir_prefers_rig_then_kit_overrides() {
        let env = |key: &str| match key {
            "RIG_CACHE_DIR" => Some(PathBuf::from("/rig-cache")),
            "KIT_CACHE_DIR" => Some(PathBuf::from("/kit-cache")),
            "XDG_CACHE_HOME" => Some(PathBuf::from("/xdg")),
            _ => None,
        };
        assert_eq!(cache_dir_from_env(env), PathBuf::from("/rig-cache"));

        let env = |key: &str| match key {
            "KIT_CACHE_DIR" => Some(PathBuf::from("/kit-cache")),
            "XDG_CACHE_HOME" => Some(PathBuf::from("/xdg")),
            _ => None,
        };
        assert_eq!(cache_dir_from_env(env), PathBuf::from("/kit-cache"));
    }

    #[test]
    fn cache_dir_falls_back_to_xdg_then_home() {
        let env = |key: &str| match key {
            "XDG_CACHE_HOME" => Some(PathBuf::from("/xdg")),
            "HOME" => Some(PathBuf::from("/home/agent")),
            _ => None,
        };
        assert_eq!(cache_dir_from_env(env), PathBuf::from("/xdg/rig"));

        let env = |key: &str| match key {
            "HOME" => Some(PathBuf::from("/home/agent")),
            _ => None,
        };
        assert_eq!(
            cache_dir_from_env(env),
            PathBuf::from("/home/agent/.cache/rig")
        );
    }
}

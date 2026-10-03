//! Outbound TLS trust roots.
//!
//! `reqwest` and `tokio-tungstenite` are built with rustls and the bundled
//! `webpki-roots` store, which contains only public CAs. A TLS-inspecting
//! corporate proxy re-signs with a private CA that the OS trusts but rustls
//! does not, so pulls and attaches fail with `UnknownIssuer` even though the
//! machine is configured correctly. We add the environment and OS anchors on
//! top of the public baseline and point `nix` (which uses libcurl, not rustls)
//! at a combined bundle.
//!
//! Anchors come from (all are added, not chained):
//! 1. `SSL_CERT_FILE`, `NIX_SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`
//! 2. the platform trust store (on macOS, the System and login keychains)
//!
//! The bundled public roots stay in place, so public sites keep working.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use crate::core::env::env_first;
use crate::core::error::RigError;
use crate::core::paths::Paths;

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

/// Extra trust anchors as DER certificates, parsed once per process.
pub fn extra_root_certs() -> &'static [CertificateDer<'static>] {
    static CERTS: OnceLock<Vec<CertificateDer<'static>>> = OnceLock::new();
    CERTS.get_or_init(|| {
        let mut certs = Vec::new();
        for pem in raw_pem() {
            for cert in CertificateDer::pem_slice_iter(pem).flatten() {
                certs.push(cert);
            }
        }
        certs
    })
}

/// The bundled public roots plus [`extra_root_certs`].
pub fn root_store() -> rustls::RootCertStore {
    let mut store = rustls::RootCertStore::empty();
    store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for cert in extra_root_certs() {
        let _ = store.add(cert.clone());
    }
    store
}

/// Add the extra anchors to a `reqwest` client builder. The client keeps its
/// bundled `webpki-roots` baseline, so only additional CAs are trusted.
pub fn with_extra_roots(mut builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    for cert in extra_root_certs() {
        if let Ok(cert) = reqwest::Certificate::from_der(cert.as_ref()) {
            builder = builder.add_root_certificate(cert);
        }
    }
    builder
}

/// A rustls client config trusting the public roots plus the extra anchors.
pub fn client_config() -> Result<rustls::ClientConfig, RigError> {
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| RigError::new(format!("cannot build TLS config: {e}")))?;
    Ok(builder
        .with_root_certificates(root_store())
        .with_no_client_auth())
}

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

/// A combined PEM bundle for `nix`, written once per process.
fn nix_bundle_path() -> Option<&'static Path> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        let sources = raw_pem();
        if sources.is_empty() {
            return None;
        }
        let bundle = combine_pem(sources);
        let path = Paths::from_env()
            .cache_dir()
            .join("certs")
            .join("ca-bundle.pem");
        crate::core::atomic::write(&path, &bundle).ok()?;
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

/// Raw PEM fragments from the environment and the platform trust store.
fn raw_pem() -> &'static [Vec<u8>] {
    static RAW: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    RAW.get_or_init(collect_raw_pem)
}

fn collect_raw_pem() -> Vec<Vec<u8>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_CERT: &[u8] = b"-----BEGIN CERTIFICATE-----\naGVsbG8=\n-----END CERTIFICATE-----\n";

    #[test]
    fn parses_certificate_blocks_and_ignores_other_pem() {
        let mut pem =
            b"-----BEGIN PRIVATE KEY-----\naGVsbG8=\n-----END PRIVATE KEY-----\n".to_vec();
        pem.extend_from_slice(ONE_CERT);
        let certs: Vec<_> = CertificateDer::pem_slice_iter(&pem).flatten().collect();
        assert_eq!(certs.len(), 1);
        assert_eq!(certs[0].as_ref(), b"hello");
    }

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
        let certs: Vec<_> = CertificateDer::pem_slice_iter(&bundle).flatten().collect();
        assert_eq!(certs.len(), 2);
    }

    #[test]
    fn root_store_keeps_the_public_baseline() {
        assert!(root_store().len() >= webpki_roots::TLS_SERVER_ROOTS.len());
    }

    #[test]
    fn extra_roots_and_bundle_are_consistent() {
        let sources = raw_pem();
        if sources.is_empty() {
            assert!(extra_root_certs().is_empty());
            return;
        }
        // Every source is a real certificate block, so at least one anchor parses.
        assert!(!extra_root_certs().is_empty());
    }
}

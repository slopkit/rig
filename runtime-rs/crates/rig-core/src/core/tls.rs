//! Outbound TLS trust roots.
//!
//! `reqwest` and `tokio-tungstenite` are built with rustls and the bundled
//! `webpki-roots` store, which contains only public CAs. A TLS-inspecting
//! corporate proxy re-signs with a private CA that the OS trusts but rustls
//! does not, so pulls and attaches fail with `UnknownIssuer` even though the
//! machine is configured correctly. We add the environment and OS anchors on
//! top of the public baseline. The fragments themselves, and the bundle `nix`
//! reads, are [`rig_nix::tls`]: one collection serves both, and this module only
//! builds rustls' view of it.
//!
//! Anchors come from (all are added, not chained):
//! 1. `SSL_CERT_FILE`, `NIX_SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`
//! 2. the platform trust store (on macOS, the System and login keychains)
//!
//! The bundled public roots stay in place, so public sites keep working.

use std::sync::OnceLock;

use rig_nix::tls::pem_fragments;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use crate::core::error::RigError;

/// Extra trust anchors as DER certificates, parsed once per process.
pub fn extra_root_certs() -> &'static [CertificateDer<'static>] {
    static CERTS: OnceLock<Vec<CertificateDer<'static>>> = OnceLock::new();
    CERTS.get_or_init(|| {
        let mut certs = Vec::new();
        for pem in pem_fragments() {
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
    fn root_store_keeps_the_public_baseline() {
        assert!(root_store().len() >= webpki_roots::TLS_SERVER_ROOTS.len());
    }

    #[test]
    fn extra_roots_and_bundle_are_consistent() {
        let sources = pem_fragments();
        if sources.is_empty() {
            assert!(extra_root_certs().is_empty());
            return;
        }
        // Every source is a real certificate block, so at least one anchor parses.
        assert!(!extra_root_certs().is_empty());
    }
}

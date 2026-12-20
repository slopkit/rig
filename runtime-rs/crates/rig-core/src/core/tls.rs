//! Outbound TLS: the crypto provider and the trust roots.
//!
//! Every HTTP client and websocket connector uses rustls on ring with the
//! platform verifier (`rustls-platform-verifier`): the OS trust store on macOS
//! and Windows, the system CA bundle on Linux (`SSL_CERT_FILE`/`SSL_CERT_DIR` or
//! the distribution's standard paths). There are no bundled public roots, so a
//! host or container with no CA bundle at all cannot make HTTPS requests.
//!
//! A TLS-inspecting corporate proxy re-signs with a private CA that the machine
//! trusts but a bare verifier may not see, so we add extra anchors on top. The
//! fragments themselves, and the bundle `nix` reads, are [`rig_nix::tls`]: one
//! collection serves both, and this module only builds rustls' view of it.
//!
//! Extra anchors come from (all are added, not chained):
//! 1. `SSL_CERT_FILE`, `NIX_SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`
//! 2. the system CA files and, on macOS, the System and login keychains

use std::sync::{Arc, OnceLock};

use rig_nix::tls::pem_fragments;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use crate::core::error::RigError;

/// Install ring as the process rustls provider unless one is set.
///
/// reqwest is built with `rustls-no-provider` (no aws-lc) and panics when it
/// builds a client with no provider installed. Binaries call this first thing
/// in `main`; the client builders here call it again so tests and library
/// callers that skip `main` still work.
pub fn ensure_crypto_provider() {
    slopkit_analytics::ensure_crypto_provider();
}

/// Extra trust anchors as DER certificates, parsed once per process. A block
/// rustls cannot use as a trust anchor is dropped here, because the platform
/// verifier refuses to build when one extra root is bad.
pub fn extra_root_certs() -> &'static [CertificateDer<'static>] {
    static CERTS: OnceLock<Vec<CertificateDer<'static>>> = OnceLock::new();
    CERTS.get_or_init(|| usable_anchors(pem_fragments()))
}

fn usable_anchors(fragments: &[Vec<u8>]) -> Vec<CertificateDer<'static>> {
    let mut certs = Vec::new();
    for pem in fragments {
        for cert in CertificateDer::pem_slice_iter(pem).flatten() {
            if rustls::RootCertStore::empty().add(cert.clone()).is_ok() {
                certs.push(cert);
            }
        }
    }
    certs
}

/// Add the extra anchors to a `reqwest` client builder, on top of the platform
/// verifier's roots.
pub fn with_extra_roots(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    ensure_crypto_provider();
    builder.tls_certs_merge(
        extra_root_certs()
            .iter()
            .filter_map(|cert| reqwest::Certificate::from_der(cert.as_ref()).ok()),
    )
}

/// A rustls client config: ring, the platform verifier, and the extra anchors.
pub fn client_config() -> Result<rustls::ClientConfig, RigError> {
    // rustls 0.23.48 deprecates ring's provider (no post-quantum key exchange); SlopKit stays on ring by choice.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls_platform_verifier::Verifier::new_with_extra_roots(
        extra_root_certs().iter().cloned(),
        provider.clone(),
    )
    .map_err(|e| RigError::new(format!("cannot build TLS config: {e}")))?;
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| RigError::new(format!("cannot build TLS config: {e}")))?;
    Ok(builder
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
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
    fn drops_anchors_rustls_cannot_use() {
        // "hello" is a certificate block but not a certificate: the platform
        // verifier would refuse every client if it reached it.
        assert!(usable_anchors(&[ONE_CERT.to_vec()]).is_empty());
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

    #[test]
    fn builds_a_client_config_without_a_preinstalled_provider() {
        assert!(client_config().is_ok());
    }
}

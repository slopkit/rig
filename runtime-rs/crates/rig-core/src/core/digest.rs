//! The SHA-256 and HMAC-SHA256 helpers shared across rig-core, the runtime
//! and the CLI.
//!
//! Tokens, JWT records, personal home names, OCI digests, analytics ids and the
//! CLI's own checks all take their lowercase hex SHA-256 from here, and the
//! registry S3 client, the webhook verifier and the secret guard take their
//! HMAC-SHA256 from here too. Streaming callers keep their own
//! `Sha256::new()` hasher; this module is for in-memory slices.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

/// Lowercase hex SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// A token's id as listings show it and `DELETE /v1/tokens/{id}` takes it:
/// the first 16 hex characters of the SHA-256 of the secret. A holder computes
/// it without asking the runner (`rig runner rm`).
pub fn token_id(secret: &str) -> String {
    sha256_hex(secret.as_bytes())[..16].to_string()
}

/// `sha256:<hex>` of a finished SHA-256 hasher, for streaming callers.
pub fn sha256_finalize(hasher: Sha256) -> String {
    format!("sha256:{}", hex::encode(Digest::finalize(hasher)))
}

/// Raw HMAC-SHA256 tag. HMAC accepts any key length.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// Lowercase hex HMAC-SHA256, the form a signature header carries.
pub fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    hex::encode(hmac_sha256(key, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_of_nothing_is_the_empty_payload_digest() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn token_id_is_the_first_16_hex_of_the_secret_hash() {
        assert_eq!(token_id("secret"), "2bb80d537b1da3e3");
    }

    #[test]
    fn hmac_matches_the_rfc_4231_style_fox_vector() {
        // HMAC-SHA256("key", "The quick brown fox jumps over the lazy dog").
        assert_eq!(
            hmac_sha256_hex(b"key", b"The quick brown fox jumps over the lazy dog"),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }
}

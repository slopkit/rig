//! The wire format of a runtime JWT: a compact JWS signed with the runner's
//! ed25519 key (EdDSA), sealed with age to the same runner.
//!
//! ```text
//! rigjwt1.<kid>.<base64url(age(<64-byte EdDSA signature> || <claims JSON>))>
//! ```
//!
//! The JWS travels decoded to keep the token under a kilobyte (base64 inside
//! base64 costs a third): the protected header is fixed
//! (`{"alg":"EdDSA","typ":"JWT"}`), the signature covers the standard compact
//! signing input `base64url(header).base64url(claims)`, and [`compact_jws`]
//! rebuilds the compact form.
//!
//! `kid` is the first 8 hex characters of SHA-256 of the runner's DID, so a
//! client can tell which runner a token belongs to without reading it. Only
//! the issuing runner reads or writes a token: the claims include the private
//! key of the token's secret bag (`bagIdentity`), so they must not be readable
//! by the holder.
//!
//! The spec asked for a JWE (`ECDH-ES+A256KW` on X25519). `josekit`, the only
//! maintained Rust JOSE crate with that algorithm, needs OpenSSL, aws-lc, or
//! every one of its RustCrypto backends (RSA, the NIST curves, Ed448, ~47
//! crates) to build; the spec's fallback is age around the JWS. The seal is
//! the one `RunnerIdentity::seal` already uses for create-time env.
//!
//! This module knows the format and nothing else: expiry, the denylist and the
//! records live in [`crate::token_bags`].

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};
use rig_core::core::error::RigError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Every runtime JWT starts with this; opaque tokens are hex.
pub const PREFIX: &str = "rigjwt1.";

/// `{"alg":"EdDSA","typ":"JWT"}`
const JWS_HEADER: &str = r#"{"alg":"EdDSA","typ":"JWT"}"#;

/// The claims inside a runtime JWT. Times are Unix seconds (JWT `NumericDate`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Claims {
    /// Label or principal.
    pub sub: String,
    /// Token id: the key of its record, its bag and the denylist.
    pub jti: String,
    pub iat: i64,
    /// Expiry; absent never expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exp: Option<i64>,
    pub scopes: Vec<String>,
    /// Session binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
    /// `jti` of the token that minted this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Agents this token may create sessions of; absent allows all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    /// The age X25519 identity that opens the bag: its 32 secret bytes,
    /// base64url.
    pub bag_identity: String,
    /// A home token's owner id ([`crate::tokens::Token::delegate_of`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_of: Option<String>,
}

impl std::fmt::Debug for Claims {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Claims")
            .field("sub", &self.sub)
            .field("jti", &self.jti)
            .field("iat", &self.iat)
            .field("exp", &self.exp)
            .field("scopes", &self.scopes)
            .field("sid", &self.sid)
            .field("parent", &self.parent)
            .field("agents", &self.agents)
            .field("bag_identity", &"<redacted>")
            .finish()
    }
}

/// The runner's keys, loaded once.
pub struct RunnerKeys {
    kid: String,
    signing: SigningKey,
    verifying: VerifyingKey,
    identity: std::sync::Arc<rig_core::runner::RunnerIdentity>,
    age_identity: Box<dyn age::Identity + Send + Sync>,
}

impl std::fmt::Debug for RunnerKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerKeys")
            .field("kid", &self.kid)
            .finish()
    }
}

/// `kid` for a runner DID.
pub fn kid_for(did: &str) -> String {
    hex::encode(&Sha256::digest(did.as_bytes())[..4])
}

impl RunnerKeys {
    pub fn new(
        identity: std::sync::Arc<rig_core::runner::RunnerIdentity>,
    ) -> Result<Self, RigError> {
        let keypair = identity
            .private_key()
            .key_data()
            .ed25519()
            .ok_or_else(|| RigError::new("the runner key is not ed25519"))?;
        let signing = SigningKey::from_bytes(&keypair.private.to_bytes());
        let verifying = signing.verifying_key();
        let age_identity = identity.age_identity()?;
        Ok(Self {
            kid: kid_for(&identity.did()),
            signing,
            verifying,
            identity,
            age_identity,
        })
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Sign the claims, then seal the JWS to this runner.
    pub fn issue(&self, claims: &Claims) -> Result<String, RigError> {
        let payload = serde_json::to_vec(claims)
            .map_err(|e| RigError::new(format!("cannot encode claims: {e}")))?;
        let signature = self.signing.sign(signing_input(&payload).as_bytes());
        let mut plain = signature.to_bytes().to_vec();
        plain.extend_from_slice(&payload);
        let sealed = self.identity.seal(&plain)?;
        Ok(format!(
            "{PREFIX}{}.{}",
            self.kid,
            URL_SAFE_NO_PAD.encode(sealed)
        ))
    }

    /// Seal `plain` to this runner's key, as a token's claims are sealed.
    pub fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, RigError> {
        self.identity.seal(plain)
    }

    /// Open what [`Self::seal`] sealed.
    pub fn unseal(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        let decryptor = age::Decryptor::new_buffered(sealed).ok()?;
        let mut reader = decryptor
            .decrypt(std::iter::once(
                self.age_identity.as_ref() as &dyn age::Identity
            ))
            .ok()?;
        let mut plain = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut plain).ok()?;
        Some(plain)
    }

    /// Open and verify. Says nothing about expiry or revocation.
    pub fn open(&self, token: &str) -> Result<Claims, RigError> {
        let foreign = || RigError::new("not a token this runner issued");
        let rest = token.strip_prefix(PREFIX).ok_or_else(foreign)?;
        let (kid, sealed) = rest.split_once('.').ok_or_else(foreign)?;
        if kid != self.kid {
            return Err(foreign());
        }
        let sealed = URL_SAFE_NO_PAD.decode(sealed).map_err(|_| foreign())?;
        let plain = self.unseal(&sealed).ok_or_else(foreign)?;
        let bad_signature = || RigError::new("the token signature does not verify");
        if plain.len() <= SIGNATURE_LEN {
            return Err(bad_signature());
        }
        let (signature, payload) = plain.split_at(SIGNATURE_LEN);
        let signature =
            ed25519_dalek::Signature::from_slice(signature).map_err(|_| bad_signature())?;
        self.verifying
            .verify_strict(signing_input(payload).as_bytes(), &signature)
            .map_err(|_| bad_signature())?;
        serde_json::from_slice(payload).map_err(|_| RigError::new("the token claims are invalid"))
    }
}

const SIGNATURE_LEN: usize = 64;

/// The JWS signing input (RFC 7515 §5.1) for `payload` under the fixed
/// protected header.
fn signing_input(payload: &[u8]) -> String {
    format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(JWS_HEADER),
        URL_SAFE_NO_PAD.encode(payload)
    )
}

/// The compact JWS a sealed token carries, rebuilt: what a JOSE library would
/// verify with the runner's public key.
pub fn compact_jws(plain: &[u8]) -> Option<String> {
    (plain.len() > SIGNATURE_LEN).then(|| {
        let (signature, payload) = plain.split_at(SIGNATURE_LEN);
        format!(
            "{}.{}",
            signing_input(payload),
            URL_SAFE_NO_PAD.encode(signature)
        )
    })
}

/// Whether a presented secret is a runtime JWT (as opposed to an opaque token).
pub fn looks_like_jwt(presented: &str) -> bool {
    presented.starts_with(PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> (tempfile::TempDir, RunnerKeys) {
        let dir = tempfile::tempdir().unwrap();
        let identity = rig_core::runner::RunnerIdentity::load_or_create(dir.path()).unwrap();
        let keys = RunnerKeys::new(std::sync::Arc::new(identity)).unwrap();
        (dir, keys)
    }

    fn claims() -> Claims {
        Claims {
            sub: "agency client acme".into(),
            jti: crate::token_bags::new_jti(),
            iat: 1_800_000_000,
            exp: Some(1_900_000_000),
            scopes: vec![
                "session:create".into(),
                "acp".into(),
                "secrets:write".into(),
            ],
            sid: None,
            parent: Some(crate::token_bags::new_jti()),
            agents: Some(vec!["reviewer".into(), "coder".into()]),
            bag_identity: URL_SAFE_NO_PAD.encode([7u8; 32]),
            delegate_of: None,
        }
    }

    #[test]
    fn a_typical_child_token_stays_under_a_kilobyte() {
        let (_dir, keys) = keys();
        let claims = Claims {
            sub: "agency acme reviewer".into(),
            scopes: vec!["session:create".into(), "acp".into()],
            agents: Some(vec!["reviewer".into()]),
            ..claims()
        };
        let token = keys.issue(&claims).unwrap();
        assert!(token.len() < 1024, "token is {} bytes", token.len());
    }

    #[test]
    fn a_token_round_trips() {
        let (_dir, keys) = keys();
        let claims = claims();
        let token = keys.issue(&claims).unwrap();
        assert!(looks_like_jwt(&token));
        assert!(token.len() < 1024, "token is {} bytes", token.len());
        assert!(!token.contains(&claims.bag_identity));
        assert_eq!(keys.open(&token).unwrap(), claims);

        // Inside is a standard EdDSA JWS over the claims.
        let sealed = token.rsplit_once('.').unwrap().1;
        let plain = keys
            .identity
            .open(&URL_SAFE_NO_PAD.decode(sealed).unwrap())
            .unwrap();
        let jws = compact_jws(&plain).unwrap();
        let (input, signature) = jws.rsplit_once('.').unwrap();
        let (header, payload) = input.split_once('.').unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD.decode(header).unwrap(),
            JWS_HEADER.as_bytes()
        );
        let decoded: Claims =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap();
        assert_eq!(decoded, claims);
        let signature =
            ed25519_dalek::Signature::from_slice(&URL_SAFE_NO_PAD.decode(signature).unwrap())
                .unwrap();
        keys.verifying
            .verify_strict(input.as_bytes(), &signature)
            .unwrap();
    }

    #[test]
    fn another_runner_cannot_open_a_token() {
        let (_a, a) = keys();
        let (_b, b) = keys();
        let token = a.issue(&claims()).unwrap();
        assert!(b.open(&token).is_err());
        // Even with the kid rewritten to the other runner's.
        let rest = token
            .strip_prefix(PREFIX)
            .unwrap()
            .split_once('.')
            .unwrap()
            .1;
        assert!(b.open(&format!("{PREFIX}{}.{rest}", b.kid())).is_err());
    }

    #[test]
    fn a_tampered_token_is_refused() {
        let (_dir, keys) = keys();
        let token = keys.issue(&claims()).unwrap();
        let mut bytes = token.into_bytes();
        let at = bytes.len() - 40;
        bytes[at] = if bytes[at] == b'A' { b'B' } else { b'A' };
        assert!(keys.open(&String::from_utf8(bytes).unwrap()).is_err());
    }

    #[test]
    fn a_jws_sealed_with_a_foreign_signature_is_refused() {
        // Sealing to the runner is public (its key is in its DID); the
        // signature inside is what proves the runner minted the claims.
        let (_dir, runner) = keys();
        let (_other, forger) = keys();
        let keys = runner;
        let forged = forger.issue(&claims()).unwrap();
        let sealed = forged.rsplit_once('.').unwrap().1;
        let jws = forger
            .identity
            .open(&URL_SAFE_NO_PAD.decode(sealed).unwrap())
            .unwrap();
        let resealed = keys.identity.seal(&jws).unwrap();
        let token = format!(
            "{PREFIX}{}.{}",
            keys.kid(),
            URL_SAFE_NO_PAD.encode(resealed)
        );
        assert!(keys.open(&token).is_err());
    }

    #[test]
    fn debug_never_prints_the_bag_identity() {
        let claims = claims();
        assert!(!format!("{claims:?}").contains(&claims.bag_identity));
    }

    #[test]
    fn opaque_tokens_do_not_look_like_jwts() {
        assert!(!looks_like_jwt("0123456789abcdef0123456789abcdef"));
        assert!(looks_like_jwt("rigjwt1.abcd1234.AAAA"));
    }
}

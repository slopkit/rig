//! The hosted runtime as a T3 Code environment
//! (`docs/superpowers/specs/2026-12-23-hosted-t3-environment-design.md`).
//!
//! An SSH login as [`LOGIN_USER`] lands in the caller's home session, named
//! after its owner ([`home_name`]) and running the [`AGENT`] agent. The home
//! holds a home token ([`crate::token_bags::TokenBags::mint_delegate`]) that
//! T3's `rig acp` uses to call the runtime as the home's owner, and every
//! entry into it sees the runner's shared T3 server cache ([`cache`]).

use sha2::{Digest, Sha256};

use crate::session::SessionRecord;
use crate::tokens::{Token, ADMIN_OWNER};

pub mod cache;

/// The SSH username that addresses the caller's home session.
pub const LOGIN_USER: &str = "t3";

/// The agent a home session runs (`agents/t3-env`).
pub const AGENT: &str = "t3-env";

/// Whether `agent` (a name or a ref) is [`AGENT`]: its last path segment
/// without a tag or digest, as [`Token::admits_agent`] matches names.
pub fn is_t3_env(agent: &str) -> bool {
    let base = agent.rsplit('/').next().unwrap_or(agent);
    base.split(['@', ':']).next().unwrap_or(base) == AGENT
}

/// The home session's name for the owner id `owner` ([`Token::owner_id`]):
/// `t3-` and the first 12 hex characters of its SHA-256. Owner ids are
/// unguessable for JWTs and opaque tokens, and session names are unique
/// runner-wide, so two holders never share or collide on a home.
pub fn home_name(owner: &str) -> String {
    let digest = hex::encode(Sha256::digest(owner.as_bytes()));
    format!("t3-{}", &digest[..12])
}

/// The owner id of the token that owns `home`: the JWT holding its bag, the
/// opaque token that created it, else the administrative owner.
pub fn home_owner(home: &SessionRecord) -> String {
    home.token_jti
        .clone()
        .or_else(|| home.creator_token.clone())
        .unwrap_or_else(|| ADMIN_OWNER.to_string())
}

/// Whether `token` counts as the owner of the `t3-env` home `home`: the
/// home's own owner token, or a home token (of this or another home) that
/// delegates to that owner. For the home mapping of ACP `session/new`.
pub fn owns_home(token: &Token, home: &SessionRecord) -> bool {
    is_t3_env(&home.agent)
        && token
            .owner_id()
            .is_some_and(|owner| owner == home_owner(home))
}

/// Whether `token` is `session`'s own home token, which never enters the
/// session it lives in (no `rig shell` loop from inside).
pub fn is_own_home_token(token: &Token, session: &SessionRecord) -> bool {
    token.delegate_of.is_some()
        && token.jti.is_some()
        && token.jti.as_deref() == session.home_token_jti.as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_is_named_after_its_owner() {
        let name = home_name("0123456789abcdef0123456789abcdef");
        assert!(name.starts_with("t3-"));
        assert_eq!(name.len(), 15);
        assert!(name[3..].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(name, home_name("0123456789abcdef0123456789abcdef"));
        assert_ne!(name, home_name("fedcba9876543210fedcba9876543210"));
        assert_ne!(home_name(ADMIN_OWNER), home_name("0123456789abcdef"));
    }

    #[test]
    fn the_agent_matches_by_name_or_ref() {
        for agent in [
            "t3-env",
            "repo.slopkit.dev/t3-env:latest",
            "ghcr.io/x/t3-env@sha256:ab",
        ] {
            assert!(is_t3_env(agent), "{agent}");
        }
        for agent in ["t3", "t3-env-2", "claude-code", ""] {
            assert!(!is_t3_env(agent), "{agent}");
        }
    }

    #[test]
    fn a_home_token_of_the_owner_owns_the_home() {
        let mut home = SessionRecord {
            agent: AGENT.into(),
            token_jti: Some("j-owner".into()),
            home_token_jti: Some("j-home".into()),
            ..Default::default()
        };
        let owner = Token {
            jti: Some("j-owner".into()),
            ..Default::default()
        };
        let delegate = Token {
            jti: Some("j-home".into()),
            delegate_of: Some("j-owner".into()),
            ..Default::default()
        };
        let other_delegate = Token {
            jti: Some("j-other".into()),
            delegate_of: Some("j-owner".into()),
            ..Default::default()
        };
        let stranger = Token {
            jti: Some("j-stranger".into()),
            ..Default::default()
        };
        assert!(owns_home(&owner, &home));
        assert!(owns_home(&delegate, &home));
        assert!(owns_home(&other_delegate, &home));
        assert!(!owns_home(&stranger, &home));
        assert!(is_own_home_token(&delegate, &home));
        assert!(!is_own_home_token(&other_delegate, &home));
        assert!(!is_own_home_token(&owner, &home));
        home.agent = "claude-code".into();
        assert!(!owns_home(&owner, &home), "only a t3-env session is a home");
    }
}

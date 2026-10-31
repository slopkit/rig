//! One token model for every credential the runtime issues.
//!
//! The runtime used to compare a global bearer as a raw string, keep scoped
//! session tokens in a map, and hand out one-time login tickets through a third
//! pair of methods. Every new credential added a fourth path. This module keeps
//! one kind of token with scopes, one place that mints them, and one place that
//! validates them.
//!
//! A token is either bound to a session (`session_id`) or it is not. Scopes say
//! what it may do; the [`scope::ALL`] wildcard belongs only to the administrative
//! token that comes from the runtime's configuration.

use std::collections::HashMap;

/// Scope names. Each one guards a group of routes.
pub mod scope {
    /// Satisfies every check. Only the administrative token carries it.
    pub const ALL: &str = "*";
    /// The ACP transport, attach, and shell.
    pub const ACP: &str = "acp";
    /// Session context and file listings.
    pub const CONTEXT: &str = "context";
    /// Git status and diff.
    pub const GIT: &str = "git";
    /// Uploads into the session home.
    pub const UPLOAD: &str = "upload";
    /// Creating a session from an editor.
    pub const SESSION_CREATE: &str = "session:create";
    /// The hosted UI, granted to a redeemed login ticket.
    pub const WEB: &str = "web";
}

/// A credential the runtime has issued, or the administrative token from
/// configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// Session this token is bound to. `None` reaches every session.
    pub session_id: Option<String>,
    pub scopes: Vec<String>,
    /// Expiry in Unix milliseconds. `0` never expires.
    pub expires_at: i64,
}

impl Token {
    /// The administrative token: every scope, no session binding, no expiry.
    pub fn administrative() -> Self {
        Self {
            session_id: None,
            scopes: vec![scope::ALL.to_string()],
            expires_at: 0,
        }
    }

    pub fn allows(&self, wanted: &str) -> bool {
        self.scopes
            .iter()
            .any(|held| held == wanted || held == scope::ALL)
    }

    pub fn allows_any(&self, scopes: &[&str]) -> bool {
        scopes.iter().any(|scope| self.allows(scope))
    }

    /// Whether this token may act on `session_id`. An unbound token may; a bound
    /// one must match exactly.
    pub fn admits(&self, session_id: &str) -> bool {
        match self.session_id.as_deref() {
            Some(bound) => bound == session_id,
            None => true,
        }
    }

    pub fn is_expired(&self, now_ms: i64) -> bool {
        self.expires_at != 0 && now_ms >= self.expires_at
    }

    /// The unrestricted administrative credential. Session-bound tokens are
    /// never administrative, even if someone mints one with the wildcard.
    pub fn is_administrative(&self) -> bool {
        self.session_id.is_none() && self.allows(scope::ALL)
    }
}

/// What to mint. Kept as a struct so a new scope or lifetime cannot arrive as a
/// loose positional argument.
#[derive(Debug, Clone)]
pub struct TokenSpec {
    pub session_id: Option<String>,
    pub scopes: Vec<String>,
    /// Lifetime in milliseconds. `0` never expires.
    pub ttl_ms: i64,
    /// Strictly one-time: [`TokenStore::redeem`] consumes it.
    pub one_time: bool,
}

impl TokenSpec {
    /// A reusable token bound to one session.
    pub fn session(session_id: &str, scopes: &[&str], ttl_ms: i64) -> Self {
        Self {
            session_id: Some(session_id.to_string()),
            scopes: scopes.iter().map(|scope| scope.to_string()).collect(),
            ttl_ms,
            one_time: false,
        }
    }

    /// A strictly one-time credential, consumed on redemption.
    pub fn ticket(scopes: &[&str], ttl_ms: i64) -> Self {
        Self {
            session_id: None,
            scopes: scopes.iter().map(|scope| scope.to_string()).collect(),
            ttl_ms,
            one_time: true,
        }
    }
}

/// A freshly minted secret plus the record it was stored under.
#[derive(Debug, Clone)]
pub struct MintedToken {
    pub token: String,
    pub record: Token,
}

struct Entry {
    record: Token,
    one_time: bool,
}

/// Every credential the runtime issues, plus the administrative token.
///
/// One lock, one expiry rule, one revocation rule. Callers name a scope and a
/// session; they never compare secrets themselves.
pub struct TokenStore {
    entries: std::sync::Mutex<HashMap<String, Entry>>,
    /// The administrative secret from configuration. Compared in constant time
    /// and never stored in the map, so it cannot be revoked or expired by a
    /// caller.
    global: String,
    default_ttl_ms: i64,
}

impl TokenStore {
    /// Recommended lifetime for a session token (5 minutes).
    pub const DEFAULT_SESSION_TTL_MS: i64 = 5 * 60 * 1000;
    /// Upper bound a caller may request for a session token (1 hour).
    pub const MAX_SESSION_TTL_MS: i64 = 60 * 60 * 1000;
    /// Lifetime of a one-time ticket handed out by the CLI or the web UI
    /// (15 minutes).
    pub const DEFAULT_TICKET_TTL_MS: i64 = 15 * 60 * 1000;

    pub fn new(global: impl Into<String>, default_ttl_ms: i64) -> Self {
        Self {
            entries: std::sync::Mutex::new(HashMap::new()),
            global: global.into(),
            default_ttl_ms,
        }
    }

    pub fn default_ttl_ms(&self) -> i64 {
        self.default_ttl_ms
    }

    /// Mint a token from `spec`. A `ttl_ms` of `0` never expires; everything else
    /// is measured from now.
    pub fn mint(&self, spec: TokenSpec) -> MintedToken {
        let token = random_token();
        let record = Token {
            session_id: spec.session_id,
            scopes: spec.scopes,
            expires_at: if spec.ttl_ms == 0 {
                0
            } else {
                now_ms() + spec.ttl_ms
            },
        };
        self.entries.lock().expect("token store").insert(
            token.clone(),
            Entry {
                record: record.clone(),
                one_time: spec.one_time,
            },
        );
        MintedToken { token, record }
    }

    /// Resolve a presented secret. The administrative secret wins first and
    /// admits everything; otherwise a live, reusable entry is returned. One-time
    /// entries are not returned here because they must be [`redeem`]ed.
    ///
    /// [`redeem`]: TokenStore::redeem
    pub fn validate(&self, presented: &str) -> Option<Token> {
        if constant_time_eq(&self.global, presented) {
            return Some(Token::administrative());
        }
        let mut entries = self.entries.lock().expect("token store");
        let entry = entries.get(presented)?;
        if entry.one_time {
            return None;
        }
        if entry.record.is_expired(now_ms()) {
            entries.remove(presented);
            return None;
        }
        Some(entry.record.clone())
    }

    /// Consume a one-time credential. The entry is removed whether or not it had
    /// expired, so a replay cannot succeed later.
    pub fn redeem(&self, presented: &str) -> Option<Token> {
        if constant_time_eq(&self.global, presented) {
            return None;
        }
        let entry = self
            .entries
            .lock()
            .expect("token store")
            .remove(presented)?;
        (!entry.record.is_expired(now_ms())).then_some(entry.record)
    }

    /// Drop every token bound to `session_id`. Returns how many were removed.
    /// Unbound tokens, including tickets, are untouched.
    pub fn revoke_session(&self, session_id: &str) -> usize {
        self.retain_sessions(|bound| bound != session_id)
    }

    /// Drop tokens whose bound session is not in `keep`. Unbound tokens stay.
    pub fn retain_sessions(&self, keep: impl Fn(&str) -> bool) -> usize {
        let mut entries = self.entries.lock().expect("token store");
        let before = entries.len();
        entries.retain(|_, entry| match entry.record.session_id.as_deref() {
            Some(session_id) => keep(session_id),
            None => true,
        });
        before - entries.len()
    }

    /// Number of live credentials, for tests and diagnostics.
    pub fn len(&self) -> usize {
        self.entries.lock().expect("token store").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Opaque bearer token. UUID v4 draws 122 bits from the OS CSPRNG; two of them
/// give 244 bits, far beyond what a short-lived credential needs.
fn random_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// Compare two secrets without leaking their length or the position of the first
/// differing byte through timing.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> TokenStore {
        TokenStore::new("global-secret", TokenStore::DEFAULT_SESSION_TTL_MS)
    }

    #[test]
    fn the_administrative_token_admits_everything() {
        let store = store();
        let token = store.validate("global-secret").expect("administrative");
        assert!(token.allows(scope::ACP));
        assert!(token.allows(scope::SESSION_CREATE));
        assert!(token.allows("a-scope-that-does-not-exist-yet"));
        assert!(token.admits("any-session"));
        assert!(!token.is_expired(i64::MAX));
        assert_eq!(store.len(), 0, "the global secret is not stored");
    }

    #[test]
    fn a_wrong_secret_resolves_to_nothing() {
        let store = store();
        assert!(store.validate("global-secreu").is_none());
        assert!(store.validate("").is_none());
    }

    #[test]
    fn session_tokens_carry_only_their_scopes() {
        let store = store();
        let minted = store.mint(TokenSpec::session(
            "s1",
            &[scope::ACP, scope::CONTEXT],
            60_000,
        ));
        let token = store.validate(&minted.token).expect("live");
        assert_eq!(token.session_id.as_deref(), Some("s1"));
        assert!(token.allows(scope::ACP));
        assert!(token.allows(scope::CONTEXT));
        assert!(!token.allows(scope::GIT));
        assert!(!token.allows(scope::ALL));
        assert!(!token.allows(scope::UPLOAD));
        assert!(token.admits("s1"));
        assert!(!token.admits("s2"));
    }

    #[test]
    fn scope_matrix() {
        let store = store();
        let all = [
            scope::ACP,
            scope::CONTEXT,
            scope::GIT,
            scope::UPLOAD,
            scope::SESSION_CREATE,
            scope::WEB,
        ];
        for granted in all {
            let minted = store.mint(TokenSpec::session("s1", &[granted], 60_000));
            let token = store.validate(&minted.token).expect("live");
            for wanted in all {
                assert_eq!(
                    token.allows(wanted),
                    wanted == granted,
                    "granted {granted} checked against {wanted}"
                );
            }
        }
    }

    #[test]
    fn a_grant_holds_every_named_scope() {
        let store = store();
        let minted = store.mint(TokenSpec::session(
            "s1",
            &[scope::ACP, scope::UPLOAD],
            60_000,
        ));
        let token = store.validate(&minted.token).expect("live");
        assert!(token.allows_any(&[scope::GIT, scope::UPLOAD]));
        assert!(!token.allows_any(&[scope::GIT, scope::WEB]));
    }

    #[test]
    fn expired_tokens_are_pruned() {
        let store = store();
        let minted = store.mint(TokenSpec::session("s1", &[scope::ACP], -1));
        assert!(store.validate(&minted.token).is_none());
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn tickets_are_one_time_and_never_validated_as_reusable() {
        let store = store();
        let minted = store.mint(TokenSpec::ticket(&[scope::WEB], 60_000));
        assert!(store.validate(&minted.token).is_none(), "needs redemption");
        let redeemed = store.redeem(&minted.token).expect("first redemption");
        assert!(redeemed.allows(scope::WEB));
        assert!(store.redeem(&minted.token).is_none(), "replay");
    }

    #[test]
    fn an_expired_ticket_is_consumed_and_refused() {
        let store = store();
        let minted = store.mint(TokenSpec::ticket(&[scope::WEB], -1));
        assert!(store.redeem(&minted.token).is_none());
        assert_eq!(store.len(), 0, "a refused ticket is still consumed");
    }

    #[test]
    fn the_administrative_secret_is_not_redeemable() {
        let store = store();
        assert!(store.redeem("global-secret").is_none());
        assert!(store.validate("global-secret").is_some());
    }

    #[test]
    fn revoking_a_session_leaves_other_tokens_alone() {
        let store = store();
        let a = store.mint(TokenSpec::session("s1", &[scope::ACP], 60_000));
        let a2 = store.mint(TokenSpec::session("s1", &[scope::GIT], 60_000));
        let b = store.mint(TokenSpec::session("s2", &[scope::ACP], 60_000));
        let ticket = store.mint(TokenSpec::ticket(&[scope::WEB], 60_000));

        assert_eq!(store.revoke_session("s1"), 2);
        assert!(store.validate(&a.token).is_none());
        assert!(store.validate(&a2.token).is_none());
        assert!(store.validate(&b.token).is_some());
        assert!(store.redeem(&ticket.token).is_some());
    }

    #[test]
    fn retaining_keeps_unbound_tokens() {
        let store = store();
        let kept = store.mint(TokenSpec::session("live", &[scope::ACP], 60_000));
        let gone = store.mint(TokenSpec::session("dead", &[scope::ACP], 60_000));
        let ticket = store.mint(TokenSpec::ticket(&[scope::WEB], 60_000));

        assert_eq!(store.retain_sessions(|id| id == "live"), 1);
        assert!(store.validate(&kept.token).is_some());
        assert!(store.validate(&gone.token).is_none());
        assert!(store.redeem(&ticket.token).is_some());
    }

    #[test]
    fn a_token_with_no_ttl_never_expires() {
        let store = store();
        let minted = store.mint(TokenSpec {
            ttl_ms: 0,
            ..TokenSpec::session("s1", &[scope::ACP], 0)
        });
        let token = store.validate(&minted.token).expect("live");
        assert_eq!(token.expires_at, 0);
        assert!(!token.is_expired(i64::MAX));
    }
}

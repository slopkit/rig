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
use std::path::{Path, PathBuf};

use rig_core::core::error::RigError;
use rig_core::core::time::now_millis;
use serde::{Deserialize, Serialize};

use crate::constant_time;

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
    /// Pushing store paths and registering images (closure push).
    pub const STORE_WRITE: &str = "store:write";
    /// Writing secrets into the bag of this JWT token or a descendant's.
    pub const SECRETS_WRITE: &str = "secrets:write";
    /// Minting child JWT tokens (`POST /v1/tokens`).
    pub const TOKENS_MINT: &str = "tokens:mint";

    /// Every scope a grant may name. `*` is not one: only configuration and an
    /// administrator's device approval carry it.
    pub const KNOWN: [&str; 9] = [
        ACP,
        CONTEXT,
        GIT,
        UPLOAD,
        SESSION_CREATE,
        WEB,
        STORE_WRITE,
        SECRETS_WRITE,
        TOKENS_MINT,
    ];
}

/// A credential the runtime has issued, or the administrative token from
/// configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Token {
    /// Session this token is bound to. `None` reaches every session.
    pub session_id: Option<String>,
    pub scopes: Vec<String>,
    /// Expiry in Unix milliseconds. `0` never expires.
    pub expires_at: i64,
    /// A JWT token's id (`jti`). Opaque tokens have none.
    pub jti: Option<String>,
    /// Agents a JWT token may create sessions of. `None` allows every agent.
    pub agents: Option<Vec<String>>,
    /// The key that opens a JWT token's secret bag.
    pub bag: Option<BagKey>,
    /// An opaque token's id: the first 16 hex characters of the SHA-256 of
    /// its secret, as `GET /v1/tokens` lists it. Sessions the token creates
    /// record it ([`SessionRecord::creator_token`]). JWTs and the
    /// administrative token have none.
    ///
    /// [`SessionRecord::creator_token`]: crate::session::SessionRecord::creator_token
    pub opaque_id: Option<String>,
    /// Tenants whose sessions this token may list, read, stop and delete,
    /// and nothing more (`label:agency`): the administrative token mints it
    /// for a session that manages other sessions ([`Token::manages_session`]).
    pub manages: Vec<String>,
    /// A home token's owner (the `delegateOf` claim): the owner id
    /// ([`Token::owner_id`]) of the token whose personal home session holds
    /// it. Such a token acts as that owner: it reaches what the owner
    /// reaches and what it creates belongs to the owner.
    pub delegate_of: Option<String>,
    /// Tenants whose sessions a home token of the administrative owner
    /// reaches beside its own: the runner's [`ADMIN_HOME_TENANTS_ENV`], set
    /// when the token is validated. Empty for every other token.
    pub home_tenants: Vec<String>,
}

/// `TENANT[;TENANT…]` ([`crate::session_origin::session_tenants`]): the
/// tenants the administrator's personal homes reach. The administrative token
/// reaches every session of the runner, other people's too, so its home gets
/// only the ones listed here. Unset: what the home created itself.
pub const ADMIN_HOME_TENANTS_ENV: &str = "RIG_ADMIN_HOME_TENANTS";

/// Read [`ADMIN_HOME_TENANTS_ENV`].
pub fn admin_home_tenants() -> Result<Vec<String>, RigError> {
    parse_home_tenants(&rig_core::core::env::var(ADMIN_HOME_TENANTS_ENV).unwrap_or_default())
}

fn parse_home_tenants(raw: &str) -> Result<Vec<String>, RigError> {
    raw.split(';')
        .map(str::trim)
        .filter(|tenant| !tenant.is_empty())
        .map(|tenant| {
            if crate::session_origin::valid_tenant(tenant) {
                Ok(tenant.to_string())
            } else {
                Err(RigError::new(format!(
                    "{ADMIN_HOME_TENANTS_ENV}: {tenant:?} is no tenant (operator, label:<label>, \
                     trigger:<key>, jwt:<id> or token:<id>)"
                )))
            }
        })
        .collect()
}

/// The owner id of the administrative token ([`Token::owner_id`]).
pub const ADMIN_OWNER: &str = "admin";

/// What an owner id ([`Token::owner_id`]) names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerKind<'a> {
    /// The administrative token.
    Admin,
    /// An opaque token, by its id (16 hex characters).
    Opaque(&'a str),
    /// A JWT, by its `jti`.
    Jwt(&'a str),
}

impl<'a> OwnerKind<'a> {
    /// Read an owner id. Opaque ids are 16 hex characters, a `jti` is 32
    /// ([`crate::token_bags::new_jti`]), so the two never collide.
    pub fn of(owner: &'a str) -> Self {
        if owner == ADMIN_OWNER {
            Self::Admin
        } else if owner.len() == 16 && owner.bytes().all(|b| b.is_ascii_hexdigit()) {
            Self::Opaque(owner)
        } else {
            Self::Jwt(owner)
        }
    }
}

/// Whether `session` belongs to the owner `owner` names: the JWT that holds
/// its bag, the opaque token that created it or that it was handed to. The
/// administrative owner holds every session (a home token of that owner does
/// not: [`Token::reaches_session`]).
pub fn owned_by(session: &crate::session::SessionRecord, owner: &str) -> bool {
    match OwnerKind::of(owner) {
        OwnerKind::Admin => true,
        OwnerKind::Jwt(jti) => session.token_jti.as_deref() == Some(jti),
        OwnerKind::Opaque(id) => {
            session.creator_token.as_deref() == Some(id)
                || session.handed_to.iter().any(|h| h == id)
        }
    }
}

/// Whether `session` acts for one of `tenants`.
fn of_tenants(session: &crate::session::SessionRecord, tenants: &[String]) -> bool {
    !tenants.is_empty()
        && crate::session_origin::session_tenants(
            session.token_jti.as_deref(),
            session.creator_token.as_deref(),
            session.trigger_key.as_deref(),
        )
        .iter()
        .any(|tenant| tenants.contains(tenant))
}

/// The private half of a token's bag key (an age X25519 identity). It comes
/// from the token's claims and lives only as long as the request does.
#[derive(Clone, PartialEq, Eq)]
pub struct BagKey(pub(crate) String);

impl std::fmt::Debug for BagKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BagKey(<redacted>)")
    }
}

impl Token {
    /// The administrative token: every scope, no session binding, no expiry.
    pub fn administrative() -> Self {
        Self {
            scopes: vec![scope::ALL.to_string()],
            ..Self::default()
        }
    }

    /// Whether this token may create a session of `agent`. A token without an
    /// `agents` list may create any. A listed name matches the requested agent
    /// exactly, or its last path segment without a tag or digest
    /// (`reviewer` admits `ghcr.io/acme/reviewer:1`).
    pub fn admits_agent(&self, agent: &str) -> bool {
        let Some(allowed) = &self.agents else {
            return true;
        };
        let base = agent.rsplit('/').next().unwrap_or(agent);
        let base = base.split(['@', ':']).next().unwrap_or(base);
        allowed.iter().any(|name| name == agent || name == base)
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

    /// Who this token acts for: its `delegateOf` for a home token, else the
    /// JWT's `jti`, the opaque token's id, or [`ADMIN_OWNER`]. `None` for a
    /// session-bound token, which owns nothing. A personal home is named
    /// after it, and lane A's home mapping compares it: a home token of `H`'s
    /// owner counts as `H`'s owner.
    pub fn owner_id(&self) -> Option<String> {
        if let Some(owner) = &self.delegate_of {
            return Some(owner.clone());
        }
        if self.is_administrative() {
            return Some(ADMIN_OWNER.to_string());
        }
        if self.session_id.is_some() {
            return None;
        }
        self.jti.clone().or_else(|| self.opaque_id.clone())
    }

    /// This token itself, as the creator of an ACP session: the JWT's `jti`,
    /// the opaque token's id, or [`ADMIN_OWNER`]. Unlike [`Self::owner_id`], a
    /// home token is not its owner here, so a client in a home that opens a
    /// session its owner started elsewhere is not that session's creator.
    /// `None` for a session-bound token, which creates nothing.
    pub fn creator_id(&self) -> Option<String> {
        if self.session_id.is_some() {
            return None;
        }
        if self.is_administrative() {
            return Some(ADMIN_OWNER.to_string());
        }
        self.jti.clone().or_else(|| self.opaque_id.clone())
    }

    /// The owner id a home token delegates to (`delegateOf`), `None` for any
    /// other token.
    pub fn delegate_of(&self) -> Option<&str> {
        self.delegate_of.as_deref()
    }

    /// Whether this token reaches `session` at all: lists it, reads it,
    /// resumes or loads it, enters it. Scopes then decide what it may do
    /// there. The one ownership rule behind the HTTP routes, the WebSockets,
    /// the SSH server and ACP:
    ///
    /// - the administrative token reaches every session;
    /// - a token bound to a session reaches that session;
    /// - a JWT bound to none reaches the sessions it created
    ///   ([`SessionRecord::token_jti`]);
    /// - any other token bound to none (a connect link, a runner login)
    ///   reaches the sessions it created ([`SessionRecord::creator_token`])
    ///   and the ones handed to it ([`SessionRecord::handed_to`]);
    /// - a home token reaches what its owner reaches, but no home. One of the
    ///   administrative owner reaches what it created and the sessions of
    ///   the tenants the runner lists ([`ADMIN_HOME_TENANTS_ENV`]).
    ///
    /// [`SessionRecord::token_jti`]: crate::session::SessionRecord::token_jti
    /// [`SessionRecord::creator_token`]: crate::session::SessionRecord::creator_token
    /// [`SessionRecord::handed_to`]: crate::session::SessionRecord::handed_to
    pub fn reaches_session(&self, session: &crate::session::SessionRecord) -> bool {
        if self.is_administrative() {
            return true;
        }
        if let Some(bound) = &self.session_id {
            return *bound == session.id;
        }
        if let Some(owner) = &self.delegate_of {
            // A process inside a home holds this token: entering a home with
            // it would loop.
            if session.home_token_jti.is_some() {
                return false;
            }
            if OwnerKind::of(owner) != OwnerKind::Admin {
                return owned_by(session, owner);
            }
            if of_tenants(session, &self.home_tenants) {
                return true;
            }
        }
        match (&self.jti, &self.opaque_id) {
            (Some(jti), _) => session.token_jti.as_deref() == Some(jti.as_str()),
            (None, Some(id)) => {
                session.creator_token.as_deref() == Some(id.as_str())
                    || session.handed_to.contains(id)
            }
            (None, None) => false,
        }
    }

    /// Whether this token manages `session`: lists, reads, stops or deletes
    /// it without entering it. The administrative token manages every
    /// session; a token minted with `manages` those of the listed tenants
    /// ([`crate::session_origin::session_tenants`]); any other token none.
    pub fn manages_session(&self, session: &crate::session::SessionRecord) -> bool {
        if self.is_administrative() {
            return true;
        }
        if self.manages.is_empty() || self.session_id.is_some() {
            return false;
        }
        of_tenants(session, &self.manages)
    }

    /// Who this token creates sessions for, as a persistent workdir claim
    /// records it ([`crate::workdir_claims`]): `None` for the administrative
    /// token (the operator), else the bound session, the JWT or the opaque
    /// token.
    pub fn tenant(&self) -> Option<String> {
        if self.is_administrative() {
            return None;
        }
        if let Some(session) = &self.session_id {
            return Some(format!("session:{session}"));
        }
        if let Some(jti) = &self.jti {
            return Some(format!("jwt:{jti}"));
        }
        Some(match &self.opaque_id {
            Some(id) => format!("token:{id}"),
            None => "token:unknown".to_string(),
        })
    }

    /// What a session this token creates records as its creator: the id of
    /// an opaque, non-administrative token bound to no session. A JWT owns
    /// what it creates through its bag ([`TokenStore::creation_bag`]).
    ///
    /// A home token's sessions belong to its owner: an opaque owner's id
    /// is recorded, a JWT owner owns through the bag.
    pub fn creator_token(&self) -> Option<String> {
        if let Some(owner) = &self.delegate_of {
            return match OwnerKind::of(owner) {
                OwnerKind::Opaque(id) => Some(id.to_string()),
                _ => None,
            };
        }
        if self.is_administrative() || self.session_id.is_some() || self.jti.is_some() {
            return None;
        }
        self.opaque_id.clone()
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
    /// It speaks for a durable token or a JWT ([`TokenStore::mint_grant`]), and
    /// so ends with it.
    granted: bool,
}

/// Every credential the runtime issues, plus the administrative token.
///
/// One lock, one expiry rule, one revocation rule. Callers name a scope and a
/// session; they never compare secrets themselves.
pub struct TokenStore {
    entries: std::sync::Mutex<HashMap<String, Entry>>,
    /// Long-lived tokens (a runner login, a redeemed connect ticket), keyed by
    /// the SHA-256 of the secret so the file never holds a usable credential.
    /// They survive a restart; everything else is minted per process.
    durable: std::sync::Mutex<HashMap<String, DurableEntry>>,
    durable_path: Option<PathBuf>,
    /// The administrative secret from configuration. Compared in constant time
    /// and never stored in the map, so it cannot be revoked or expired by a
    /// caller.
    global: String,
    default_ttl_ms: i64,
    /// JWT tokens and their bags, once the runner identity is known.
    jwt: Option<crate::token_bags::TokenBags>,
    /// What the administrator's homes reach ([`ADMIN_HOME_TENANTS_ENV`]).
    admin_home_tenants: Vec<String>,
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
            durable: std::sync::Mutex::new(HashMap::new()),
            durable_path: None,
            global: global.into(),
            default_ttl_ms,
            jwt: None,
            admin_home_tenants: Vec::new(),
        }
    }

    /// The tenants the administrator's homes reach ([`ADMIN_HOME_TENANTS_ENV`]).
    pub fn with_admin_home_tenants(mut self, tenants: Vec<String>) -> Self {
        self.admin_home_tenants = tenants;
        self
    }

    /// Accept and mint JWT tokens (see [`crate::token_bags`]).
    pub fn with_jwt(mut self, bags: crate::token_bags::TokenBags) -> Self {
        self.jwt = Some(bags);
        self
    }

    /// The JWT side of the store, when enabled.
    pub fn jwt(&self) -> Option<&crate::token_bags::TokenBags> {
        self.jwt.as_ref()
    }

    /// A JWT's bag as a session receives it: `None` for any other credential,
    /// or when this store issues no JWTs.
    pub fn session_bag(
        &self,
        token: &Token,
    ) -> Result<Option<crate::session::SessionBag>, RigError> {
        // A home token carries no bag of its own that sessions get: its JWT
        // owner's is theirs, opened with the key the owner's SSH binding
        // kept (the home was created over SSH).
        if let Some(owner) = &token.delegate_of {
            return match (OwnerKind::of(owner), self.jwt()) {
                (OwnerKind::Jwt(jti), Some(bags)) => match bags.owner_grant(jti) {
                    Some(grant) if grant.bag.is_some() => self.session_bag(&grant),
                    _ => Ok(None),
                },
                _ => Ok(None),
            };
        }
        let (Some(jti), Some(_), Some(bags)) = (&token.jti, &token.bag, self.jwt()) else {
            return Ok(None);
        };
        Ok(Some(crate::session::SessionBag {
            jti: jti.clone(),
            values: bags.bag_values(token)?,
        }))
    }

    /// The bag a session `token` creates starts with: its [`Self::session_bag`],
    /// or an empty one under its `jti` when the token's bag key is not at hand
    /// (an SSH key bound before the runner kept the key for it; see
    /// [`crate::token_bags::TokenBags::bind_ssh_key`]). Either way a JWT owns
    /// what it creates; missing values arrive when the JWT itself next reaches
    /// the session and reseals it.
    pub fn creation_bag(
        &self,
        token: &Token,
    ) -> Result<Option<crate::session::SessionBag>, RigError> {
        if let Some(bag) = self.session_bag(token)? {
            return Ok(Some(bag));
        }
        if let Some(owner) = &token.delegate_of {
            match OwnerKind::of(owner) {
                OwnerKind::Jwt(jti) => {
                    return Ok(Some(crate::session::SessionBag {
                        jti: jti.to_string(),
                        values: Default::default(),
                    }))
                }
                OwnerKind::Opaque(_) => return Ok(None),
                // The administrative owner's home token owns its sessions
                // itself (below), so they are never the operator's.
                OwnerKind::Admin => {}
            }
        }
        Ok(token.jti.as_ref().map(|jti| crate::session::SessionBag {
            jti: jti.clone(),
            values: Default::default(),
        }))
    }

    /// A store whose durable tokens live in `path` (mode 0600). A missing file
    /// is an empty store; an unreadable one is an error, because starting
    /// without it would silently log every runner out.
    pub fn with_durable_file(
        global: impl Into<String>,
        default_ttl_ms: i64,
        path: &Path,
    ) -> Result<Self, RigError> {
        let mut store = Self::new(global, default_ttl_ms);
        let loaded: HashMap<String, DurableEntry> = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| RigError::new(format!("{} is invalid: {e}", path.display())))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => {
                return Err(RigError::new(format!(
                    "cannot read {}: {e}",
                    path.display()
                )))
            }
        };
        let now = now_millis();
        store.durable = std::sync::Mutex::new(
            loaded
                .into_iter()
                .filter(|(id, entry)| !entry.token(id).is_expired(now))
                .collect(),
        );
        store.durable_path = Some(path.to_path_buf());
        Ok(store)
    }

    /// Mint a reusable token that survives a restart. `label` says who holds
    /// it (`rig on laptop`), for listing and revoking.
    pub fn mint_durable(&self, spec: TokenSpec, label: &str) -> Result<MintedToken, RigError> {
        let token = random_token();
        let record = new_token_record(&spec, &token);
        let id = durable_id(&token);
        let mut durable = self.durable.lock().expect("token store");
        durable.insert(
            id,
            DurableEntry {
                session_id: record.session_id.clone(),
                scopes: record.scopes.clone(),
                expires_at: record.expires_at,
                label: label.to_string(),
                created_at: now_millis(),
                ssh_keys: Vec::new(),
            },
        );
        self.persist(&durable)?;
        Ok(MintedToken { token, record })
    }

    /// Durable tokens, by id (a prefix of the secret's hash), for listing.
    pub fn durable_tokens(&self) -> Vec<(String, DurableEntry)> {
        let mut all: Vec<(String, DurableEntry)> = self
            .durable
            .lock()
            .expect("token store")
            .iter()
            .map(|(id, entry)| (id[..16].to_string(), entry.clone()))
            .collect();
        all.sort_by_key(|(_, entry)| entry.created_at);
        all
    }

    /// Revoke the durable token whose id starts with `id` (at least 8 hex
    /// characters). Returns the removed token's id ([`Token::opaque_id`]).
    pub fn revoke_durable(&self, id: &str) -> Result<Option<String>, RigError> {
        if id.len() < 8 {
            return Ok(None);
        }
        let mut durable = self.durable.lock().expect("token store");
        let matches: Vec<String> = durable
            .keys()
            .filter(|key| key.starts_with(id))
            .cloned()
            .collect();
        if matches.len() != 1 {
            return Ok(None);
        }
        durable.remove(&matches[0]);
        self.persist(&durable)?;
        Ok(Some(matches[0][..16].to_string()))
    }

    /// Bind an SSH public key to the durable token `presented`, so the key logs
    /// in with that token's scopes. The administrative secret is not durable,
    /// so presenting it mints a durable administrative entry to hold the key.
    /// A key bound elsewhere moves here. Returns `false` for any other token.
    pub fn bind_ssh_key(&self, presented: &str, key: &str, label: &str) -> Result<bool, RigError> {
        let key = normalize_ssh_key(key)
            .ok_or_else(|| RigError::new("not an SSH public key line (`ssh-ed25519 AAAA…`)"))?;
        if crate::jwt::looks_like_jwt(presented) {
            let Some(jwt) = &self.jwt else {
                return Ok(false);
            };
            if !jwt.bind_ssh_key(presented, &key)? {
                return Ok(false);
            }
            let mut durable = self.durable.lock().expect("token store");
            for entry in durable.values_mut() {
                entry.ssh_keys.retain(|bound| bound != &key);
            }
            self.persist(&durable)?;
            return Ok(true);
        }
        let id = if constant_time::eq(&self.global, presented) {
            let minted = self.mint_durable(
                TokenSpec {
                    session_id: None,
                    scopes: vec![scope::ALL.to_string()],
                    ttl_ms: 0,
                    one_time: false,
                },
                label,
            )?;
            durable_id(&minted.token)
        } else {
            durable_id(presented)
        };
        let mut durable = self.durable.lock().expect("token store");
        if !durable.contains_key(&id) {
            return Ok(false);
        }
        for entry in durable.values_mut() {
            entry.ssh_keys.retain(|bound| bound != &key);
        }
        if let Some(jwt) = &self.jwt {
            jwt.unbind_ssh_key(&key)?;
        }
        durable
            .get_mut(&id)
            .expect("checked above")
            .ssh_keys
            .push(key);
        self.persist(&durable)?;
        Ok(true)
    }

    /// The token an SSH public key logs in as, if one holds it and is live.
    pub fn ssh_key_token(&self, key: &str) -> Option<Token> {
        let key = normalize_ssh_key(key)?;
        let now = now_millis();
        let durable = self
            .durable
            .lock()
            .expect("token store")
            .iter()
            .find(|(_, entry)| entry.ssh_keys.contains(&key))
            .map(|(id, entry)| entry.token(id));
        match durable {
            Some(token) => (!token.is_expired(now)).then_some(token),
            None => self.jwt.as_ref()?.ssh_key_token(&key),
        }
    }

    /// Forget one reusable in-memory token (an SSH connection's, when it ends).
    pub fn revoke(&self, presented: &str) {
        self.entries.lock().expect("token store").remove(presented);
    }

    fn persist(&self, durable: &HashMap<String, DurableEntry>) -> Result<(), RigError> {
        let Some(path) = &self.durable_path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(durable).expect("json");
        rig_core::core::atomic::write_private(path, &bytes)
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
    }

    pub fn default_ttl_ms(&self) -> i64 {
        self.default_ttl_ms
    }

    /// An in-memory secret that carries `grant` as it is (session, scopes,
    /// expiry, `jti`, `agents`, the opaque id and, when the grant has one,
    /// the bag key), for a channel that speaks for the grant's holder: the SSH
    /// server's `rig-api` subsystem. It lives in this process only, and validates
    /// while the holder's own token does. Revoke it with [`Self::revoke`] when
    /// the channel ends.
    pub fn mint_grant(&self, grant: &Token) -> MintedToken {
        let token = random_token();
        let record = grant.clone();
        self.entries.lock().expect("token store").insert(
            token.clone(),
            Entry {
                record: record.clone(),
                one_time: false,
                granted: true,
            },
        );
        MintedToken { token, record }
    }

    /// Mint a token from `spec`. A `ttl_ms` of `0` never expires; everything else
    /// is measured from now.
    pub fn mint(&self, spec: TokenSpec) -> MintedToken {
        let token = random_token();
        let record = new_token_record(&spec, &token);
        self.entries.lock().expect("token store").insert(
            token.clone(),
            Entry {
                record: record.clone(),
                one_time: spec.one_time,
                granted: false,
            },
        );
        MintedToken { token, record }
    }

    /// Resolve a presented secret. The administrative secret wins first and
    /// admits everything; otherwise a live, reusable entry is returned. One-time
    /// entries are not returned here because they must be [`redeem`]ed.
    ///
    /// [`redeem`]: TokenStore::redeem
    /// Whether `value` is the administrative token from configuration.
    pub fn is_administrative_secret(&self, value: &str) -> bool {
        !self.global.is_empty() && constant_time::eq(&self.global, value)
    }

    /// Whether `value` has the shape of a token of this runtime, valid or
    /// not: the administrative token, any runtime JWT (`rigjwt1.`, expired,
    /// revoked or pruned alike) or an opaque token (64 lowercase hex, which
    /// a revoked or forgotten one keeps). What leaves the runtime in a file,
    /// such as an overlay's env, drops these.
    pub fn looks_issued_here(&self, value: &str) -> bool {
        self.is_administrative_secret(value)
            || crate::jwt::looks_like_jwt(value)
            || looks_like_opaque_token(value)
    }

    pub fn validate(&self, presented: &str) -> Option<Token> {
        if constant_time::eq(&self.global, presented) {
            return Some(Token::administrative());
        }
        if crate::jwt::looks_like_jwt(presented) {
            let mut token = self.jwt.as_ref()?.validate(presented)?;
            match token.delegate_of.as_deref().map(OwnerKind::of) {
                // A JWT owner's revocation reaches a home token through its
                // parent chain; an opaque owner's only through this check.
                Some(OwnerKind::Opaque(id)) if !self.opaque_live(id) => return None,
                Some(OwnerKind::Admin) => {
                    token.home_tenants.clone_from(&self.admin_home_tenants);
                }
                _ => {}
            }
            return Some(token);
        }
        let mut entries = self.entries.lock().expect("token store");
        let Some(entry) = entries.get(presented) else {
            drop(entries);
            return self.validate_durable(presented);
        };
        if entry.one_time {
            return None;
        }
        if entry.record.is_expired(now_millis()) {
            entries.remove(presented);
            return None;
        }
        let (token, granted) = (entry.record.clone(), entry.granted);
        drop(entries);
        if granted {
            let jwt_live = |jti: &String| self.jwt.as_ref().is_some_and(|jwt| jwt.is_live(jti));
            let live = token.jti.as_ref().is_none_or(jwt_live)
                && (token.opaque_id.as_deref()).is_none_or(|id| self.opaque_live(id));
            return live.then_some(token);
        }
        Some(token)
    }

    /// Whether the durable opaque token with id `id` still exists and has not
    /// expired.
    fn opaque_live(&self, id: &str) -> bool {
        let now = now_millis();
        self.durable
            .lock()
            .expect("token store")
            .iter()
            .any(|(key, entry)| key.starts_with(id) && !entry.token(key).is_expired(now))
    }

    fn validate_durable(&self, presented: &str) -> Option<Token> {
        let id = durable_id(presented);
        let durable = self.durable.lock().expect("token store");
        let token = durable.get(&id)?.token(&id);
        // An expired one stays on disk until it is revoked or the runtime
        // restarts; it never validates.
        (!token.is_expired(now_millis())).then_some(token)
    }

    /// Consume a one-time credential. The entry is removed whether or not it had
    /// expired, so a replay cannot succeed later.
    pub fn redeem(&self, presented: &str) -> Option<Token> {
        if constant_time::eq(&self.global, presented) {
            return None;
        }
        let entry = self
            .entries
            .lock()
            .expect("token store")
            .remove(presented)?;
        (!entry.record.is_expired(now_millis())).then_some(entry.record)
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

    /// Forget expired credentials: in-memory ones at once, JWT records an hour
    /// after they expire unless a session in `held` (by its token's jti)
    /// still needs them ([`crate::token_bags::TokenBags::prune_expired`]).
    /// Returns how many went.
    pub fn prune_expired(
        &self,
        held: &std::collections::BTreeSet<String>,
    ) -> Result<usize, RigError> {
        let now = now_millis();
        let mut gone = {
            let mut entries = self.entries.lock().expect("token store");
            let before = entries.len();
            entries.retain(|_, entry| !entry.record.is_expired(now));
            before - entries.len()
        };
        if let Some(jwt) = &self.jwt {
            let pruned =
                jwt.prune_expired(now, crate::token_bags::EXPIRED_RECORD_GRACE_MS, held)?;
            if !pruned.is_empty() {
                crate::log::runtime_log(format!("pruned {} expired token record(s)", pruned.len()));
            }
            gone += pruned.len();
        }
        Ok(gone)
    }

    /// Number of live credentials, for tests and diagnostics.
    pub fn len(&self) -> usize {
        self.entries.lock().expect("token store").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A durable token as it is stored: everything but the secret.
/// `algorithm base64`, without the comment, or `None` for anything else.
pub fn normalize_ssh_key(line: &str) -> Option<String> {
    let mut parts = line.split_whitespace();
    let algorithm = parts.next()?;
    let blob = parts.next()?;
    let plausible = algorithm.starts_with("ssh-")
        || algorithm.starts_with("ecdsa-")
        || algorithm.starts_with("sk-");
    (plausible
        && blob.len() > 16
        && blob
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)))
    .then(|| format!("{algorithm} {blob}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DurableEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub scopes: Vec<String>,
    pub expires_at: i64,
    pub label: String,
    pub created_at: i64,
    /// SSH public keys (`ssh-ed25519 AAAA…`, no comment) that log in to the
    /// built-in SSH server as this token. Revoking the token revokes them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_keys: Vec<String>,
}

impl DurableEntry {
    /// The grant this entry holds; `id` is its key in the store.
    fn token(&self, id: &str) -> Token {
        Token {
            session_id: self.session_id.clone(),
            scopes: self.scopes.clone(),
            expires_at: self.expires_at,
            opaque_id: Some(id.chars().take(16).collect()),
            manages: Vec::new(),
            ..Token::default()
        }
    }
}

/// SHA-256 of a token secret, hex: the key durable tokens and JWT records are
/// stored under.
pub fn durable_id(secret: &str) -> String {
    rig_core::core::digest::sha256_hex(secret.as_bytes())
}

/// A token's id as listings show it and `DELETE /v1/tokens/{id}` takes it:
/// the first 16 hex characters of the SHA-256 of the secret. A holder computes
/// it without asking the runner (`rig runner rm`).
pub fn token_id(secret: &str) -> String {
    rig_core::core::digest::token_id(secret)
}

/// The OAuth device authorization grant (RFC 8628), on top of this store: a
/// CLI asks for a code, a person who already holds every scope it asks for
/// approves the code in the runtime's web UI, and the CLI's poll receives a
/// durable token. Nothing here is a credential until the approval mints one.
pub struct DeviceFlow {
    grants: std::sync::Mutex<HashMap<String, DeviceGrant>>,
}

#[derive(Debug, Clone)]
pub struct DeviceRequest {
    pub user_code: String,
    pub scopes: Vec<String>,
    pub client: String,
    pub expires_at: i64,
}

struct DeviceGrant {
    request: DeviceRequest,
    outcome: Option<Result<MintedToken, ()>>,
    last_poll: i64,
}

/// What a poll learns.
#[derive(Debug)]
pub enum DevicePoll {
    Pending,
    /// Polled faster than the interval.
    SlowDown,
    Denied,
    Expired,
    Approved(Box<MintedToken>),
}

impl Default for DeviceFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceFlow {
    /// How long a code waits for approval (10 minutes).
    pub const TTL_MS: i64 = 10 * 60 * 1000;
    /// The poll interval a client is told to keep, in seconds.
    pub const INTERVAL_S: i64 = 2;
    /// Pending codes are anyone's to request; this bounds what they cost.
    const MAX_PENDING: usize = 64;

    pub fn new() -> Self {
        Self {
            grants: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Start a grant. Returns the device code (the poller's secret) and the
    /// request a person will see.
    pub fn start(
        &self,
        scopes: Vec<String>,
        client: &str,
    ) -> Result<(String, DeviceRequest), RigError> {
        let now = now_millis();
        let mut grants = self.grants.lock().expect("device flow");
        grants.retain(|_, grant| grant.request.expires_at > now);
        if grants.len() >= Self::MAX_PENDING {
            return Err(RigError::new(
                "too many logins are waiting for approval; try again in a few minutes",
            ));
        }
        let device_code = random_token();
        let request = DeviceRequest {
            user_code: user_code(),
            scopes,
            client: client.chars().take(80).collect(),
            expires_at: now + Self::TTL_MS,
        };
        grants.insert(
            device_code.clone(),
            DeviceGrant {
                request: request.clone(),
                outcome: None,
                last_poll: 0,
            },
        );
        Ok((device_code, request))
    }

    /// The pending request behind a code a person typed.
    pub fn pending(&self, user_code: &str) -> Option<DeviceRequest> {
        let wanted = normalize_user_code(user_code)?;
        let now = now_millis();
        self.grants
            .lock()
            .expect("device flow")
            .values()
            .find(|grant| {
                grant.outcome.is_none()
                    && grant.request.expires_at > now
                    && grant.request.user_code == wanted
            })
            .map(|grant| grant.request.clone())
    }

    /// Settle a pending code: `Some(token)` approves, `None` denies. Returns
    /// whether the code was pending.
    pub fn settle(&self, user_code: &str, token: Option<MintedToken>) -> bool {
        let Some(wanted) = normalize_user_code(user_code) else {
            return false;
        };
        let now = now_millis();
        let mut grants = self.grants.lock().expect("device flow");
        let Some(grant) = grants.values_mut().find(|grant| {
            grant.outcome.is_none()
                && grant.request.expires_at > now
                && grant.request.user_code == wanted
        }) else {
            return false;
        };
        grant.outcome = Some(token.ok_or(()));
        true
    }

    pub fn poll(&self, device_code: &str) -> DevicePoll {
        let now = now_millis();
        let mut grants = self.grants.lock().expect("device flow");
        let Some(grant) = grants.get_mut(device_code) else {
            return DevicePoll::Expired;
        };
        if grant.request.expires_at <= now {
            grants.remove(device_code);
            return DevicePoll::Expired;
        }
        match &grant.outcome {
            None => {
                let early = now - grant.last_poll < Self::INTERVAL_S * 1000 / 2;
                grant.last_poll = now;
                if early {
                    DevicePoll::SlowDown
                } else {
                    DevicePoll::Pending
                }
            }
            Some(_) => match grants.remove(device_code).and_then(|g| g.outcome) {
                Some(Ok(token)) => DevicePoll::Approved(Box::new(token)),
                _ => DevicePoll::Denied,
            },
        }
    }
}

/// RFC 8628's suggested alphabet: no vowels (no words), no look-alikes.
const USER_CODE_ALPHABET: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ";

fn user_code() -> String {
    let bytes = uuid::Uuid::new_v4().into_bytes();
    let chars: String = bytes
        .iter()
        .take(8)
        .map(|b| USER_CODE_ALPHABET[*b as usize % USER_CODE_ALPHABET.len()] as char)
        .collect();
    format!("{}-{}", &chars[..4], &chars[4..])
}

fn normalize_user_code(raw: &str) -> Option<String> {
    let chars: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (chars.len() == 8).then(|| format!("{}-{}", &chars[..4], &chars[4..]))
}

/// The shape [`random_token`] mints: 64 lowercase hex digits.
pub fn looks_like_opaque_token(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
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

/// The record a newly minted opaque token is stored under: its spec's session
/// and scopes, expiry from its TTL, and the id derived from its secret.
fn new_token_record(spec: &TokenSpec, token: &str) -> Token {
    Token {
        session_id: spec.session_id.clone(),
        scopes: spec.scopes.clone(),
        expires_at: if spec.ttl_ms == 0 {
            0
        } else {
            now_millis() + spec.ttl_ms
        },
        opaque_id: Some(token_id(token)),
        manages: Vec::new(),
        ..Token::default()
    }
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
    fn durable_tokens_survive_a_restart_and_never_touch_disk_in_clear() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.json");
        let store = TokenStore::with_durable_file("g", 60_000, &path).unwrap();
        let minted = store
            .mint_durable(
                TokenSpec {
                    session_id: None,
                    scopes: vec![scope::ALL.into()],
                    ttl_ms: 0,
                    one_time: false,
                },
                "rig on laptop",
            )
            .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&minted.token));
        assert!(text.contains("rig on laptop"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let restarted = TokenStore::with_durable_file("g", 60_000, &path).unwrap();
        assert!(restarted
            .validate(&minted.token)
            .unwrap()
            .is_administrative());
        let (id, _) = restarted.durable_tokens().remove(0);
        assert!(restarted.revoke_durable(&id).unwrap().is_some());
        assert!(restarted.validate(&minted.token).is_none());
        let again = TokenStore::with_durable_file("g", 60_000, &path).unwrap();
        assert!(again.validate(&minted.token).is_none());
    }

    #[test]
    fn an_ssh_key_logs_in_as_its_token_until_the_token_is_revoked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.json");
        let store = TokenStore::with_durable_file("g", 60_000, &path).unwrap();
        let minted = store
            .mint_durable(
                TokenSpec {
                    session_id: None,
                    scopes: vec![scope::ACP.into()],
                    ttl_ms: 0,
                    one_time: false,
                },
                "laptop",
            )
            .unwrap();
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExample me@laptop";
        assert!(store.bind_ssh_key(&minted.token, key, "laptop").unwrap());
        assert!(!store.bind_ssh_key("nope", key, "x").unwrap());
        assert!(store.bind_ssh_key("ssh-rsa", "garbage", "x").is_err());
        // The comment does not matter, and the binding survives a restart.
        let restarted = TokenStore::with_durable_file("g", 60_000, &path).unwrap();
        let token = restarted
            .ssh_key_token("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExample")
            .unwrap();
        assert_eq!(token.scopes, vec![scope::ACP.to_string()]);
        // The administrative secret mints an entry to hold the key, which moves.
        assert!(restarted.bind_ssh_key("g", key, "admin key").unwrap());
        assert!(restarted.ssh_key_token(key).unwrap().is_administrative());
        let (id, _) = restarted
            .durable_tokens()
            .into_iter()
            .find(|(_, entry)| entry.label == "admin key")
            .unwrap();
        assert!(restarted.revoke_durable(&id).unwrap().is_some());
        assert!(restarted.ssh_key_token(key).is_none());
    }

    /// The one ownership rule: the administrator reaches every session, a
    /// session-bound token its session, any other token the sessions it
    /// created (a JWT by `jti`, an opaque token by its id).
    #[test]
    fn a_token_reaches_the_sessions_it_created() {
        use crate::session::SessionRecord;
        let session =
            |id: &str| SessionRecord::new(id.into(), None, "echo".into(), "nix".into(), "t".into());
        let store = store();
        let connect = store.mint(TokenSpec {
            session_id: None,
            scopes: vec![scope::ACP.into(), scope::SESSION_CREATE.into()],
            ttl_ms: 0,
            one_time: false,
        });
        let token = store.validate(&connect.token).unwrap();
        let creator = token
            .creator_token()
            .expect("an opaque token records itself");
        assert_eq!(creator, token_id(&connect.token));

        let mut mine = session("mine");
        mine.creator_token = Some(creator.clone());
        let theirs = session("theirs");
        let mut a_jwts = session("jwt");
        a_jwts.token_jti = Some("j1".into());
        assert!(token.reaches_session(&mine));
        assert!(!token.reaches_session(&theirs));
        assert!(!token.reaches_session(&a_jwts));

        let jwt = Token {
            scopes: vec![scope::ACP.into()],
            jti: Some("j1".into()),
            ..Token::default()
        };
        assert!(jwt.reaches_session(&a_jwts));
        assert!(!jwt.reaches_session(&mine));
        assert_eq!(jwt.creator_token(), None, "a JWT owns through its bag");

        let admin = store.validate("global-secret").unwrap();
        assert!(admin.reaches_session(&theirs) && admin.reaches_session(&mine));
        assert_eq!(admin.creator_token(), None);

        let bound = store
            .validate(
                &store
                    .mint(TokenSpec::session("theirs", &[scope::ACP], 60_000))
                    .token,
            )
            .unwrap();
        assert!(bound.reaches_session(&theirs));
        assert!(!bound.reaches_session(&mine));
        assert_eq!(
            bound.creator_token(),
            None,
            "a session token creates nothing"
        );

        // A session handed to it (a connect ticket from the session's page).
        let mut handed = session("handed");
        handed.handed_to = vec![creator.clone()];
        assert!(token.reaches_session(&handed));
        assert!(!jwt.reaches_session(&handed));

        // A token without an id (none is minted so) reaches nothing.
        let anonymous = Token {
            scopes: vec![scope::ACP.into()],
            ..Token::default()
        };
        assert!(!anonymous.reaches_session(&theirs));
    }

    #[test]
    fn a_durable_token_keeps_its_id_across_a_restart_and_an_ssh_login() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.json");
        let store = TokenStore::with_durable_file("g", 60_000, &path).unwrap();
        let minted = store
            .mint_durable(
                TokenSpec {
                    session_id: None,
                    scopes: vec![scope::ACP.into()],
                    ttl_ms: 0,
                    one_time: false,
                },
                "editor connect link",
            )
            .unwrap();
        let id = token_id(&minted.token);
        assert_eq!(minted.record.opaque_id.as_deref(), Some(id.as_str()));
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExample me@laptop";
        assert!(store.bind_ssh_key(&minted.token, key, "laptop").unwrap());
        let restarted = TokenStore::with_durable_file("g", 60_000, &path).unwrap();
        let validated = restarted.validate(&minted.token).unwrap();
        assert_eq!(validated.opaque_id.as_deref(), Some(id.as_str()));
        let over_ssh = restarted.ssh_key_token(key).unwrap();
        assert_eq!(over_ssh.creator_token().as_deref(), Some(id.as_str()));
        // The `rig-api` channel speaks for the same token.
        let grant = restarted.mint_grant(&over_ssh);
        assert_eq!(grant.record.opaque_id.as_deref(), Some(id.as_str()));
        assert_eq!(restarted.durable_tokens()[0].0, id);
        assert!(restarted.validate(&grant.token).is_some());
        assert_eq!(restarted.revoke_durable(&id).unwrap(), Some(id));
        assert!(restarted.validate(&grant.token).is_none());
    }

    #[test]
    fn a_device_code_yields_its_token_once_after_approval() {
        let store = store();
        let flow = DeviceFlow::new();
        let (device_code, request) = flow.start(vec![scope::ACP.into()], "rig on box").unwrap();
        assert!(matches!(flow.poll(&device_code), DevicePoll::Pending));
        assert!(matches!(flow.poll(&device_code), DevicePoll::SlowDown));
        let typed = request.user_code.to_lowercase().replace('-', "");
        assert_eq!(flow.pending(&typed).unwrap().client, "rig on box");
        let token = store
            .mint_durable(TokenSpec::ticket(&[scope::ACP], 0), "x")
            .unwrap();
        assert!(flow.settle(&typed, Some(token.clone())));
        assert!(!flow.settle(&typed, None), "settled once");
        match flow.poll(&device_code) {
            DevicePoll::Approved(got) => assert_eq!(got.token, token.token),
            other => panic!("{other:?}"),
        }
        assert!(matches!(flow.poll(&device_code), DevicePoll::Expired));
    }

    #[test]
    fn a_denied_device_code_never_yields_a_token() {
        let flow = DeviceFlow::new();
        let (device_code, request) = flow.start(vec![], "c").unwrap();
        assert!(flow.settle(&request.user_code, None));
        assert!(matches!(flow.poll(&device_code), DevicePoll::Denied));
        assert!(flow.pending("BBBB-BBBB").is_none());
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

//! JWT runtime tokens and their secret bags.
//!
//! A JWT token ([`crate::jwt`]) carries the private half of an age X25519 key
//! pair (`bagIdentity`). The runner keeps the public half (`bagRecipient`) and
//! each secret value encrypted to it, one ciphertext per name:
//!
//! - `runner/tokens/<jti>.json`: `{ hash, parent, label, createdAt, expiresAt,
//!   scopes, sessionId, agents, bagRecipient, secrets: { NAME: <age> }, sshKeys }`
//! - `runner/revoked.json`: the `jti` denylist.
//!
//! Anyone allowed to write adds a value without the token; reading a value
//! takes the token, which only this runner can open. A copy of the data
//! directory alone reveals names, never values.
//!
//! Validation opens the token, checks `exp`, then walks the token and every
//! ancestor through the denylist, so revoking a token revokes everything it
//! minted, now and later.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::{Arc, Mutex};

use age::secrecy::ExposeSecret as _;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use rig_core::core::atomic::write_private;
use rig_core::core::error::RigError;
use rig_core::core::time::now_millis;
use serde::{Deserialize, Serialize};

use crate::jwt::{Claims, RunnerKeys};
use crate::tokens::{durable_id, scope, BagKey, OwnerKind, Token};

/// Longest secret value a bag takes (a Codex `auth.json` is a few KiB).
pub const MAX_SECRET_BYTES: usize = 64 * 1024;
/// Longest parent chain validation walks; deeper is refused.
const MAX_DEPTH: usize = 32;
/// Most token records one bucket keeps: a mint into a full bucket is refused
/// until [`TokenBags::prune_expired`] (each lifecycle tick) or a revocation
/// makes room there. A bucket is one root's descendants, or the top-level
/// records (minted by an administrative token) of one label family, so a
/// burst under one root or one label (an operator's control tokens) never
/// blocks another root's children (Agency's role tokens) or another
/// family's top-level mints. Only an administrative token starts a bucket.
pub const MAX_RECORDS_PER_BUCKET: usize = 5_000;
/// How long an expired record stays listed before it is pruned.
pub const EXPIRED_RECORD_GRACE_MS: i64 = 60 * 60 * 1000;

/// A label's family: the label up to its last `/` (`agency/operator-control/x`
/// → `agency/operator-control`), or the whole label without one.
fn label_family(label: &str) -> &str {
    label.rsplit_once('/').map_or(label, |(family, _)| family)
}

/// A fresh token id: 128 random bits, hex.
pub fn new_jti() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// What the runner stores for one JWT token. Never the token, never a value
/// in clear.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenRecord {
    /// SHA-256 of the token string.
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub label: String,
    pub created_at: i64,
    /// Unix milliseconds; `0` never expires.
    #[serde(default)]
    pub expires_at: i64,
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    /// The bag's age recipient (`age1…`).
    pub bag_recipient: String,
    /// Secret name → base64 of the value's age ciphertext to `bag_recipient`.
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    /// SSH public keys that log in as this token.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_keys: Vec<String>,
    /// The token's bag key (`bagIdentity`) sealed to the runner key (base64
    /// age), kept only while an SSH key is bound to the token: the holder
    /// bound the key so it logs in as the token, and a session it creates
    /// over SSH gets the token's bag. Dropped with the last key and on
    /// revocation. See the ADR's threat model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_bag_key: Option<String>,
    /// Tenants whose sessions the token manages ([`Token::manages_session`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manages: Vec<String>,
    /// A home token's owner id (`delegateOf`, see [`Self::mint_delegate`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_of: Option<String>,
}

impl std::fmt::Debug for TokenRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenRecord")
            .field("parent", &self.parent)
            .field("label", &self.label)
            .field("scopes", &self.scopes)
            .field("session_id", &self.session_id)
            .field("agents", &self.agents)
            .field("secrets", &self.secrets.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl TokenRecord {
    /// The token's grant as the record states it, without the bag key: what an
    /// SSH key bound to the token logs in with, before the bag key is opened.
    fn grant(&self, jti: &str) -> Token {
        Token {
            session_id: self.session_id.clone(),
            scopes: self.scopes.clone(),
            expires_at: self.expires_at,
            jti: Some(jti.to_string()),
            agents: self.agents.clone(),
            bag: None,
            opaque_id: None,
            manages: self.manages.clone(),
            delegate_of: self.delegate_of.clone(),
            home_tenants: Vec::new(),
        }
    }

    pub fn secret_names(&self) -> Vec<String> {
        self.secrets.keys().cloned().collect()
    }
}

/// One row of a listing: metadata and secret names, never values.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenView {
    pub id: String,
    pub kind: &'static str,
    pub label: String,
    pub scopes: Vec<String>,
    pub created_at: i64,
    pub expires_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub manages: Vec<String>,
    pub secrets: Vec<String>,
    pub revoked: bool,
}

/// Why a token operation was refused.
#[derive(Debug)]
pub enum TokenError {
    /// The caller may not do this (403).
    Forbidden(String),
    /// The request is malformed (400).
    Invalid(String),
    /// No such token, or it is revoked (404).
    NotFound(String),
    Internal(RigError),
}

impl TokenError {
    pub fn message(&self) -> String {
        match self {
            Self::Forbidden(m) | Self::Invalid(m) | Self::NotFound(m) => m.clone(),
            Self::Internal(e) => e.message.clone(),
        }
    }
}

impl From<RigError> for TokenError {
    fn from(e: RigError) -> Self {
        Self::Internal(e)
    }
}

/// What to mint. Everything optional falls back to the minter's own grant.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MintRequest {
    #[serde(default)]
    pub label: Option<String>,
    /// Defaults to the minter's scopes, less `*`, `tokens:mint` and
    /// `secrets:write`.
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    #[serde(default)]
    pub agents: Option<Vec<String>>,
    /// Lifetime from now, in milliseconds.
    #[serde(default)]
    pub ttl_ms: Option<i64>,
    /// Absolute expiry, Unix milliseconds. Wins over `ttl_ms`.
    #[serde(default)]
    pub expires_at: Option<i64>,
    /// Bind the token to one session.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Start the bag as a copy of the minter's. Defaults to true when the
    /// minter has a bag.
    #[serde(default)]
    pub copy_bag: Option<bool>,
    /// A token this one replaces (administrative minter only): the new token
    /// starts with the old one's bag, the old one is revoked, and the route
    /// hands the old one's sessions to the new one. A token this runner did
    /// not issue (another key, a wiped record) replaces nothing.
    #[serde(default)]
    pub replaces: Option<ReplacedToken>,
    /// Tenants whose sessions the token may list, read, stop and delete
    /// (administrative minter only; `label:<root label>` keys only): what a
    /// session that stops other sessions holds instead of the
    /// administrative token.
    #[serde(default)]
    pub manages: Option<Vec<String>>,
}

/// The token string a mint replaces. Never printed.
#[derive(Clone, Default, Deserialize)]
#[serde(transparent)]
pub struct ReplacedToken(pub String);

impl std::fmt::Debug for ReplacedToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReplacedToken(..)")
    }
}

/// A freshly minted JWT: the token (returned once) and its record.
#[derive(Debug, Clone)]
pub struct MintedJwt {
    pub token: String,
    pub jti: String,
    pub record: TokenRecord,
    /// The `jti` of the token this one replaced, now revoked.
    pub replaced: Option<String>,
    /// Every token the replacement revoked: the replaced one and its
    /// descendants. The replaced one's sessions move to the new token; its
    /// descendants' are the caller's to retire, as on any revocation.
    pub revoked: Vec<String>,
}

#[derive(Default)]
struct State {
    records: HashMap<String, TokenRecord>,
    revoked: BTreeSet<String>,
}

impl State {
    /// `jti` and its ancestors, nearest first. `None` when a record is missing
    /// or the chain is too deep.
    fn chain(&self, jti: &str) -> Option<Vec<String>> {
        let mut chain = vec![jti.to_string()];
        let mut current = self.records.get(jti)?;
        while let Some(parent) = &current.parent {
            if chain.len() >= MAX_DEPTH || chain.contains(parent) {
                return None;
            }
            chain.push(parent.clone());
            current = self.records.get(parent)?;
        }
        Some(chain)
    }

    /// The cap bucket a record with this `parent` and `label` counts in: its
    /// root's descendants, or its label family when it is top-level.
    fn bucket(&self, parent: Option<&str>, label: &str) -> String {
        let Some(mut top) = parent.map(str::to_string) else {
            return format!("family:{}", label_family(label));
        };
        for _ in 0..MAX_DEPTH {
            match self.records.get(&top).and_then(|r| r.parent.clone()) {
                Some(next) => top = next,
                None => break,
            }
        }
        format!("root:{top}")
    }

    /// How many records count in `bucket`.
    fn bucket_len(&self, bucket: &str) -> usize {
        self.records
            .values()
            .filter(|r| self.bucket(r.parent.as_deref(), &r.label) == bucket)
            .count()
    }

    fn is_revoked(&self, jti: &str) -> bool {
        match self.chain(jti) {
            Some(chain) => chain.iter().any(|id| self.revoked.contains(id)),
            None => true,
        }
    }

    /// Whether `jti` is `ancestor` or descends from it.
    fn within(&self, jti: &str, ancestor: &str) -> bool {
        self.chain(jti)
            .is_some_and(|chain| chain.iter().any(|id| id == ancestor))
    }
}

/// JWT tokens, their records and bags. Owned by [`crate::tokens::TokenStore`].
pub struct TokenBags {
    keys: RunnerKeys,
    dir: PathBuf,
    revoked_path: PathBuf,
    state: Arc<Mutex<State>>,
}

/// A read-only view of the runner's JWT tree: who a session's token acts for
/// ([`crate::session_origin::session_tenants`]). Shares the store's state, so
/// mints and revocations show at once.
#[derive(Clone)]
pub struct TokenTree(Arc<Mutex<State>>);

impl TokenTree {
    /// `jwt:<id>` for `jti` and every token above it, `label:<label>` of the
    /// top one (a root, which only the administrative token mints), and
    /// `operator` when `jti` itself is administrative. Empty when the token is
    /// unknown, revoked (itself or a parent) or its chain is broken.
    pub fn tenants_of(&self, jti: &str) -> Vec<String> {
        let state = self.0.lock().expect("token bags");
        let Some(chain) = state.chain(jti) else {
            return Vec::new();
        };
        if chain.iter().any(|id| state.revoked.contains(id)) {
            return Vec::new();
        }
        let mut tenants: Vec<String> = chain.iter().map(|id| format!("jwt:{id}")).collect();
        if let Some(top) = chain.last().and_then(|id| state.records.get(id)) {
            tenants.push(format!("label:{}", top.label));
        }
        if state.records.get(jti).is_some_and(|record| {
            record.session_id.is_none() && record.scopes.iter().any(|s| s == scope::ALL)
        }) {
            tenants.push(crate::session_origin::OPERATOR_TENANT.to_string());
        }
        tenants
    }
}

impl TokenBags {
    /// The tree view [`TokenTree`] of this store.
    pub fn tree(&self) -> TokenTree {
        TokenTree(self.state.clone())
    }

    /// Load `<runner_dir>/tokens/*.json` and `<runner_dir>/revoked.json`. An
    /// unreadable record is an error: starting without it would revoke a token
    /// silently (and every token it minted).
    pub fn load(
        identity: Arc<rig_core::runner::RunnerIdentity>,
        runner_dir: &Path,
    ) -> Result<Self, RigError> {
        let dir = runner_dir.join("tokens");
        let revoked_path = runner_dir.join("revoked.json");
        let mut state = State::default();
        match std::fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries {
                    let path = entry
                        .map_err(|e| RigError::new(format!("cannot read {}: {e}", dir.display())))?
                        .path();
                    if path.extension().and_then(|e| e.to_str()) != Some("json") {
                        continue;
                    }
                    let Some(jti) = path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let bytes = std::fs::read(&path).map_err(|e| {
                        RigError::new(format!("cannot read {}: {e}", path.display()))
                    })?;
                    let record: TokenRecord = serde_json::from_slice(&bytes).map_err(|e| {
                        RigError::new(format!("{} is invalid: {e}", path.display()))
                    })?;
                    state.records.insert(jti.to_string(), record);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(RigError::new(format!("cannot read {}: {e}", dir.display()))),
        }
        match std::fs::read(&revoked_path) {
            Ok(bytes) => {
                state.revoked = serde_json::from_slice(&bytes).map_err(|e| {
                    RigError::new(format!("{} is invalid: {e}", revoked_path.display()))
                })?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(RigError::new(format!(
                    "cannot read {}: {e}",
                    revoked_path.display()
                )))
            }
        }
        Ok(Self {
            keys: RunnerKeys::new(identity)?,
            dir,
            revoked_path,
            state: Arc::new(Mutex::new(state)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("token bags")
    }

    /// Forget every record that expired more than `grace_ms` before `now`
    /// and that nothing still needs: no session in `held` was created with it
    /// or with a token below it (a session's tenants are its token's chain,
    /// [`TokenTree::tenants_of`]), and no SSH key logs in as it. Removed from
    /// memory, from disk and from the denylist; returns their ids. A child
    /// never outlives its parent (`mint` caps its expiry), so no kept record
    /// loses an ancestor. Each wake mints a day-long operator control token,
    /// so without this the store would only grow.
    pub fn prune_expired(
        &self,
        now: i64,
        grace_ms: i64,
        held: &BTreeSet<String>,
    ) -> Result<Vec<String>, RigError> {
        let mut state = self.lock();
        let mut needed = BTreeSet::new();
        for jti in held {
            if let Some(chain) = state.chain(jti) {
                needed.extend(chain);
            } else {
                needed.insert(jti.clone());
            }
        }
        let gone: Vec<String> = state
            .records
            .iter()
            .filter(|(jti, record)| {
                record.expires_at != 0
                    && record.expires_at.saturating_add(grace_ms) <= now
                    && record.ssh_keys.is_empty()
                    && !needed.contains(*jti)
            })
            .map(|(jti, _)| jti.clone())
            .collect();
        if gone.is_empty() {
            return Ok(gone);
        }
        for jti in &gone {
            let path = self.dir.join(format!("{jti}.json"));
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(RigError::new(format!(
                        "cannot remove {}: {e}",
                        path.display()
                    )))
                }
            }
            state.records.remove(jti);
        }
        let before = state.revoked.len();
        let records = &state.records;
        let revoked: BTreeSet<String> = state
            .revoked
            .iter()
            .filter(|jti| records.contains_key(*jti))
            .cloned()
            .collect();
        if revoked.len() != before {
            self.persist_revoked(&revoked)?;
            state.revoked = revoked;
        }
        Ok(gone)
    }

    fn persist_record(&self, jti: &str, record: &TokenRecord) -> Result<(), RigError> {
        let path = self.dir.join(format!("{jti}.json"));
        let bytes = serde_json::to_vec_pretty(record).expect("json");
        write_private(&path, &bytes)
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
    }

    fn persist_revoked(&self, revoked: &BTreeSet<String>) -> Result<(), RigError> {
        let bytes = serde_json::to_vec_pretty(revoked).expect("json");
        write_private(&self.revoked_path, &bytes).map_err(|e| {
            RigError::new(format!("cannot write {}: {e}", self.revoked_path.display()))
        })
    }

    /// Resolve a presented JWT: open it, check expiry, its record and the
    /// denylist for it and every ancestor.
    pub fn validate(&self, presented: &str) -> Option<Token> {
        let claims = self.keys.open(presented).ok()?;
        let now = now_millis();
        if claims
            .exp
            .is_some_and(|exp| now >= exp.saturating_mul(1000))
        {
            return None;
        }
        let state = self.lock();
        let record = state.records.get(&claims.jti)?;
        if !crate::constant_time::eq(&record.hash, &durable_id(presented)) {
            return None;
        }
        if state.is_revoked(&claims.jti) {
            return None;
        }
        Some(Token {
            session_id: claims.sid,
            scopes: claims.scopes,
            expires_at: claims.exp.map(|exp| exp * 1000).unwrap_or(0),
            jti: Some(claims.jti),
            agents: claims.agents,
            bag: Some(BagKey(claims.bag_identity)),
            opaque_id: None,
            manages: record.manages.clone(),
            delegate_of: claims.delegate_of,
            home_tenants: Vec::new(),
        })
    }

    /// Mint a token for `minter`. An administrative minter mints anything; a
    /// `tokens:mint` JWT mints a child no wider than itself.
    pub fn mint(&self, minter: &Token, request: MintRequest) -> Result<MintedJwt, TokenError> {
        let admin = minter.is_administrative();
        if minter.delegate_of.is_some() {
            return Err(TokenError::Forbidden(
                "a home token cannot mint tokens".into(),
            ));
        }
        if !admin && !minter.allows(scope::TOKENS_MINT) {
            return Err(TokenError::Forbidden(
                "minting a token takes the administrative token or tokens:mint".into(),
            ));
        }
        let manages = request.manages.clone().unwrap_or_default();
        if !manages.is_empty() {
            if !admin {
                return Err(TokenError::Forbidden(
                    "only the administrative token mints a token that manages sessions".into(),
                ));
            }
            if let Some(bad) = manages.iter().find(|key| {
                key.strip_prefix("label:")
                    .is_none_or(|label| label.trim().is_empty() || label != label.trim())
            }) {
                return Err(TokenError::Invalid(format!(
                    "manages takes label:<root label> keys only, not {bad:?}"
                )));
            }
        }
        if !admin && minter.jti.is_none() {
            return Err(TokenError::Forbidden(
                "only a JWT token mints children; this one is opaque".into(),
            ));
        }
        let scopes = match request.scopes {
            Some(scopes) => scopes,
            None => minter
                .scopes
                .iter()
                .filter(|s| {
                    ![scope::ALL, scope::TOKENS_MINT, scope::SECRETS_WRITE].contains(&s.as_str())
                })
                .cloned()
                .collect(),
        };
        if !manages.is_empty() && !scopes.is_empty() {
            return Err(TokenError::Invalid(
                "a token that manages sessions holds no scope: it only lists, reads, stops and deletes them".into(),
            ));
        }
        for wanted in &scopes {
            if wanted != scope::ALL && !scope::KNOWN.contains(&wanted.as_str()) {
                return Err(TokenError::Invalid(format!("unknown scope {wanted}")));
            }
            if !minter.allows(wanted) {
                return Err(TokenError::Forbidden(format!(
                    "a child cannot hold {wanted}: its parent does not"
                )));
            }
        }
        let session_id = match (&minter.session_id, request.session_id) {
            (Some(bound), Some(wanted)) if *bound != wanted => {
                return Err(TokenError::Forbidden(
                    "a child of a session token is bound to the same session".into(),
                ))
            }
            (Some(bound), _) => Some(bound.clone()),
            (None, wanted) => wanted,
        };
        let agents = match (&minter.agents, request.agents) {
            (Some(allowed), Some(wanted)) => {
                if let Some(extra) = wanted.iter().find(|a| !allowed.contains(a)) {
                    return Err(TokenError::Forbidden(format!(
                        "a child cannot reach agent {extra}: its parent does not"
                    )));
                }
                Some(wanted)
            }
            (Some(allowed), None) => Some(allowed.clone()),
            (None, wanted) => wanted,
        };
        let now = now_millis();
        // Zero is no expiry; a time before now is refused, not read as none.
        let wanted = match (request.expires_at, request.ttl_ms) {
            (Some(at), _) if at != 0 => Some(at),
            (_, Some(ttl)) if ttl != 0 => Some(now.saturating_add(ttl)),
            _ => None,
        };
        if wanted.is_some_and(|at| at <= now) {
            return Err(TokenError::Invalid("the expiry is in the past".into()));
        }
        let mut expires_at = wanted.unwrap_or(0);
        if minter.expires_at != 0 {
            if expires_at == 0 {
                expires_at = minter.expires_at;
            } else if expires_at > minter.expires_at {
                return Err(TokenError::Forbidden(
                    "a child cannot outlive its parent".into(),
                ));
            }
        }
        let copy_bag = request.copy_bag.unwrap_or(minter.bag.is_some());
        if copy_bag && minter.bag.is_none() {
            return Err(TokenError::Invalid(
                "copyBag needs a minter with a bag (a JWT token)".into(),
            ));
        }
        let replaced = match &request.replaces {
            Some(_) if !admin => {
                return Err(TokenError::Forbidden(
                    "replacing a token takes the administrative token".into(),
                ))
            }
            Some(old) => self.issued(&old.0),
            None => None,
        };

        let bag_identity = age::x25519::Identity::generate();
        let bag_recipient = bag_identity.to_public();
        let mut secrets = BTreeMap::new();
        // A replaced token's bag first, so a value the minter also holds wins.
        if let Some(old) = &replaced {
            for (name, value) in self.bag_values(old)? {
                secrets.insert(name, seal_value(&bag_recipient, value.as_bytes())?);
            }
        }
        if copy_bag {
            for (name, value) in self.bag_values(minter)? {
                secrets.insert(name, seal_value(&bag_recipient, value.as_bytes())?);
            }
        }
        let jti = new_jti();
        let label = request
            .label
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| "token".into())
            .chars()
            .take(120)
            .collect::<String>();
        let claims = Claims {
            sub: label.clone(),
            jti: jti.clone(),
            iat: now / 1000,
            // Round down so the claim never outlives the record's expiry.
            exp: (expires_at != 0).then_some(expires_at / 1000),
            scopes: scopes.clone(),
            sid: session_id.clone(),
            parent: minter.jti.clone(),
            agents: agents.clone(),
            bag_identity: bag_key_claim(&bag_identity)?,
            delegate_of: None,
        };
        let token = self.keys.issue(&claims)?;
        let record = TokenRecord {
            hash: durable_id(&token),
            parent: minter.jti.clone(),
            label,
            created_at: now,
            expires_at: claims.exp.map(|exp| exp * 1000).unwrap_or(0),
            scopes,
            session_id,
            agents,
            bag_recipient: bag_recipient.to_string(),
            secrets,
            ssh_keys: Vec::new(),
            ssh_bag_key: None,
            manages,
            delegate_of: None,
        };
        let mut record = record;
        {
            let mut state = self.lock();
            // SSH keys bound to a live replaced token log in as its
            // successor, with the successor's bag key sealed as a binding
            // seals it. Revoking the old token below unbinds them there.
            if let Some(old) = replaced.as_ref().and_then(|old| old.jti.as_ref()) {
                let keys = state
                    .records
                    .get(old)
                    .filter(|_| !state.is_revoked(old))
                    .map(|old| old.ssh_keys.clone())
                    .unwrap_or_default();
                if !keys.is_empty() {
                    record.ssh_keys = keys;
                    record.ssh_bag_key =
                        Some(STANDARD.encode(self.keys.seal(claims.bag_identity.as_bytes())?));
                }
            }
            if let Some(parent) = &minter.jti {
                if state.is_revoked(parent) {
                    return Err(TokenError::Forbidden("the minting token is revoked".into()));
                }
            }
            let bucket = state.bucket(minter.jti.as_deref(), &record.label);
            if state.bucket_len(&bucket) >= MAX_RECORDS_PER_BUCKET {
                let what = match minter.jti {
                    Some(_) => "this token's root holds".to_string(),
                    None => format!(
                        "top-level tokens in label family {:?} hold",
                        label_family(&record.label)
                    ),
                };
                return Err(TokenError::Forbidden(format!(
                    "{what} {MAX_RECORDS_PER_BUCKET} token records, the limit; revoke unused tokens (expired ones are pruned an hour after they expire)"
                )));
            }
            self.persist_record(&jti, &record)?;
            state.records.insert(jti.clone(), record.clone());
        }
        // Revoking here (not through `DELETE /v1/tokens`) does not retire
        // the old token's sessions: they move to this one.
        let (replaced, revoked) = match replaced.and_then(|old| old.jti) {
            Some(old) => {
                let revoked = self.revoke(minter, &old)?;
                (Some(old), revoked)
            }
            None => (None, Vec::new()),
        };
        Ok(MintedJwt {
            token,
            jti,
            record,
            replaced,
            revoked,
        })
    }

    /// Whether the token `jti` is known and not revoked.
    pub fn is_live(&self, jti: &str) -> bool {
        !self.lock().is_revoked(jti)
    }

    /// The ids of the live home tokens ([`Self::mint_delegate`]).
    pub fn delegates(&self) -> Vec<String> {
        let state = self.lock();
        state
            .records
            .iter()
            .filter(|(jti, record)| record.delegate_of.is_some() && !state.is_revoked(jti))
            .map(|(jti, _)| jti.clone())
            .collect()
    }

    /// Mint the home token of a personal home whose owner is the
    /// owner id `owner` ([`Token::owner_id`]): `delegateOf: owner`, scopes
    /// `acp`, `session:create` and `upload`, the owner's `agents` claim, and
    /// no expiry of its own. A JWT owner is its parent, so revoking the owner
    /// revokes it and it never outlives the owner; an opaque owner's
    /// revocation is checked at validation
    /// ([`crate::tokens::TokenStore::validate`]). Its own bag stays empty:
    /// sessions it creates get the owner's.
    pub fn mint_delegate(&self, owner: &str, label: &str) -> Result<MintedJwt, TokenError> {
        let (parent, agents, expires_at) = match OwnerKind::of(owner) {
            OwnerKind::Jwt(jti) => {
                let state = self.lock();
                let record = state
                    .records
                    .get(jti)
                    .filter(|_| !state.is_revoked(jti))
                    .ok_or_else(|| {
                        TokenError::NotFound(format!("the home's owner token {jti} is revoked"))
                    })?;
                (
                    Some(jti.to_string()),
                    record.agents.clone(),
                    record.expires_at,
                )
            }
            OwnerKind::Opaque(_) | OwnerKind::Admin => (None, None, 0),
        };
        let scopes: Vec<String> = [scope::ACP, scope::SESSION_CREATE, scope::UPLOAD]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let now = now_millis();
        let bag_identity = age::x25519::Identity::generate();
        let jti = new_jti();
        let label: String = label.chars().take(120).collect();
        let claims = Claims {
            sub: label.clone(),
            jti: jti.clone(),
            iat: now / 1000,
            exp: (expires_at != 0).then_some(expires_at / 1000),
            scopes: scopes.clone(),
            sid: None,
            parent: parent.clone(),
            agents: agents.clone(),
            bag_identity: bag_key_claim(&bag_identity)?,
            delegate_of: Some(owner.to_string()),
        };
        let token = self.keys.issue(&claims)?;
        let record = TokenRecord {
            hash: durable_id(&token),
            parent: parent.clone(),
            label,
            created_at: now,
            expires_at: claims.exp.map(|exp| exp * 1000).unwrap_or(0),
            scopes,
            session_id: None,
            agents,
            bag_recipient: bag_identity.to_public().to_string(),
            secrets: BTreeMap::new(),
            ssh_keys: Vec::new(),
            ssh_bag_key: None,
            manages: Vec::new(),
            delegate_of: Some(owner.to_string()),
        };
        let mut state = self.lock();
        if parent.as_deref().is_some_and(|p| state.is_revoked(p)) {
            return Err(TokenError::NotFound(
                "the home's owner token is revoked".into(),
            ));
        }
        let bucket = state.bucket(parent.as_deref(), &record.label);
        if state.bucket_len(&bucket) >= MAX_RECORDS_PER_BUCKET {
            return Err(TokenError::Forbidden(format!(
                "the home's owner holds {MAX_RECORDS_PER_BUCKET} token records, the limit"
            )));
        }
        self.persist_record(&jti, &record)?;
        state.records.insert(jti.clone(), record.clone());
        Ok(MintedJwt {
            token,
            jti,
            record,
            replaced: None,
            revoked: Vec::new(),
        })
    }

    /// The token `presented` is, when this runner issued it and still keeps
    /// its record, whether or not it expired or was revoked: what a
    /// replacement takes over. Its bag key comes along, so a bag that a
    /// revocation did not empty can be copied.
    fn issued(&self, presented: &str) -> Option<Token> {
        let claims = self.keys.open(presented).ok()?;
        let state = self.lock();
        let record = state.records.get(&claims.jti)?;
        if !crate::constant_time::eq(&record.hash, &durable_id(presented)) {
            return None;
        }
        let mut token = record.grant(&claims.jti);
        token.bag = Some(BagKey(claims.bag_identity));
        Some(token)
    }

    /// Every value in `token`'s bag, decrypted with the key it carries. Empty
    /// for a token without a bag. A value that does not decrypt is skipped and
    /// logged by name.
    pub fn bag_values(&self, token: &Token) -> Result<BTreeMap<String, String>, RigError> {
        let (Some(jti), Some(bag)) = (&token.jti, &token.bag) else {
            return Ok(BTreeMap::new());
        };
        let secrets = match self.lock().records.get(jti) {
            Some(record) => record.secrets.clone(),
            None => return Ok(BTreeMap::new()),
        };
        let identity = bag_key_identity(&bag.0)?;
        let mut values = BTreeMap::new();
        for (name, sealed) in secrets {
            let opened = STANDARD
                .decode(sealed.as_bytes())
                .ok()
                .and_then(|bytes| age::decrypt(&identity, &bytes).ok())
                .and_then(|plain| String::from_utf8(plain).ok());
            match opened {
                Some(value) => {
                    values.insert(name, value);
                }
                None => crate::log::runtime_log(format!(
                    "token {jti}: secret {name} does not open with the token's bag key; skipped"
                )),
            }
        }
        Ok(values)
    }

    /// Whether `actor` may act on token `jti`'s bag or revoke it: the
    /// administrator, or a JWT that is `jti` or one of its ancestors.
    fn reaches(&self, state: &State, actor: &Token, jti: &str) -> bool {
        actor.is_administrative()
            || actor
                .jti
                .as_deref()
                .is_some_and(|own| state.within(jti, own))
    }

    fn writable<'a>(
        &self,
        state: &'a mut State,
        actor: &Token,
        jti: &str,
    ) -> Result<&'a mut TokenRecord, TokenError> {
        if !actor.is_administrative() && !actor.allows(scope::SECRETS_WRITE) {
            return Err(TokenError::Forbidden(
                "writing a bag takes the administrative token or secrets:write".into(),
            ));
        }
        if !state.records.contains_key(jti) || state.is_revoked(jti) {
            return Err(TokenError::NotFound(format!("no live token {jti}")));
        }
        if !self.reaches(state, actor, jti) {
            return Err(TokenError::Forbidden(
                "secrets:write reaches only this token's bag and its descendants'".into(),
            ));
        }
        Ok(state.records.get_mut(jti).expect("checked above"))
    }

    /// Encrypt `value` to token `jti`'s bag under `name`. No token of the
    /// target is needed: the record holds the recipient.
    pub fn set_secret(
        &self,
        actor: &Token,
        jti: &str,
        name: &str,
        value: &str,
    ) -> Result<(), TokenError> {
        if !valid_secret_name(name) {
            return Err(TokenError::Invalid(format!(
                "{name:?} is not a secret name (letters, digits and _, not starting with a digit)"
            )));
        }
        if value.len() > MAX_SECRET_BYTES {
            return Err(TokenError::Invalid(format!(
                "a secret value is at most {MAX_SECRET_BYTES} bytes"
            )));
        }
        let mut state = self.lock();
        let record = self.writable(&mut state, actor, jti)?;
        let recipient = age::x25519::Recipient::from_str(&record.bag_recipient)
            .map_err(|e| RigError::new(format!("token {jti} has an invalid bag recipient: {e}")))?;
        let mut next = record.clone();
        next.secrets
            .insert(name.to_string(), seal_value(&recipient, value.as_bytes())?);
        self.persist_record(jti, &next)?;
        *record = next;
        Ok(())
    }

    /// Remove `name` from token `jti`'s bag. Returns whether it was there.
    pub fn unset_secret(&self, actor: &Token, jti: &str, name: &str) -> Result<bool, TokenError> {
        let mut state = self.lock();
        let record = self.writable(&mut state, actor, jti)?;
        if !record.secrets.contains_key(name) {
            return Ok(false);
        }
        let mut next = record.clone();
        next.secrets.remove(name);
        self.persist_record(jti, &next)?;
        *record = next;
        Ok(true)
    }

    /// Revoke `jti` and every token it minted, directly or not. Their bags are
    /// emptied: nothing can open them any more. Returns the revoked ids.
    pub fn revoke(&self, actor: &Token, jti: &str) -> Result<Vec<String>, TokenError> {
        let mut state = self.lock();
        if !state.records.contains_key(jti) {
            return Err(TokenError::NotFound(format!("no token {jti}")));
        }
        if !self.reaches(&state, actor, jti) {
            return Err(TokenError::Forbidden(
                "a token revokes only itself and its descendants".into(),
            ));
        }
        let gone: Vec<String> = state
            .records
            .keys()
            .filter(|id| state.within(id, jti))
            .cloned()
            .collect();
        let mut revoked = state.revoked.clone();
        revoked.extend(gone.iter().cloned());
        self.persist_revoked(&revoked)?;
        state.revoked = revoked;
        for id in &gone {
            let Some(record) = state.records.get_mut(id) else {
                continue;
            };
            if record.secrets.is_empty()
                && record.ssh_keys.is_empty()
                && record.ssh_bag_key.is_none()
            {
                continue;
            }
            let mut next = record.clone();
            next.secrets.clear();
            next.ssh_keys.clear();
            next.ssh_bag_key = None;
            self.persist_record(id, &next)?;
            *record = next;
        }
        Ok(gone)
    }

    fn view(state: &State, jti: &str, record: &TokenRecord) -> TokenView {
        TokenView {
            id: jti.to_string(),
            kind: "jwt",
            label: record.label.clone(),
            scopes: record.scopes.clone(),
            created_at: record.created_at,
            expires_at: record.expires_at,
            parent: record.parent.clone(),
            session_id: record.session_id.clone(),
            agents: record.agents.clone(),
            manages: record.manages.clone(),
            secrets: record.secret_names(),
            revoked: state.is_revoked(jti),
        }
    }

    /// Tokens `actor` may see: all for the administrator, else itself and its
    /// descendants. Oldest first.
    pub fn list(&self, actor: &Token) -> Vec<TokenView> {
        let state = self.lock();
        let mut views: Vec<TokenView> = state
            .records
            .iter()
            .filter(|(jti, _)| self.reaches(&state, actor, jti))
            .map(|(jti, record)| Self::view(&state, jti, record))
            .collect();
        views.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        views
    }

    /// One token, if `actor` may see it.
    pub fn show(&self, actor: &Token, jti: &str) -> Result<TokenView, TokenError> {
        let state = self.lock();
        let Some(record) = state.records.get(jti) else {
            return Err(TokenError::NotFound(format!("no token {jti}")));
        };
        if !self.reaches(&state, actor, jti) {
            return Err(TokenError::Forbidden(
                "a token sees only itself and its descendants".into(),
            ));
        }
        Ok(Self::view(&state, jti, record))
    }

    pub fn contains(&self, jti: &str) -> bool {
        self.lock().records.contains_key(jti)
    }

    /// Bind `key` (normalized) to the JWT `presented`. `false` when the token
    /// does not validate.
    ///
    /// The token's bag key is sealed to the runner key next to the binding,
    /// so a session the key creates over SSH gets the bag without the token
    /// travelling. That is the one place the runner keeps a bag key: the
    /// holder asked for it by binding the key, and it goes with the last key
    /// and on revocation.
    pub fn bind_ssh_key(&self, presented: &str, key: &str) -> Result<bool, RigError> {
        let Some(token) = self.validate(presented) else {
            return Ok(false);
        };
        // A home token lives in its home session; a key would carry it out.
        if token.delegate_of.is_some() {
            return Ok(false);
        }
        let jti = token.jti.expect("a validated JWT has a jti");
        let sealed_key = match &token.bag {
            Some(bag) => Some(STANDARD.encode(self.keys.seal(bag.0.as_bytes())?)),
            None => None,
        };
        self.unbind_ssh_key(key)?;
        let mut state = self.lock();
        let Some(record) = state.records.get_mut(&jti) else {
            return Ok(false);
        };
        let mut next = record.clone();
        next.ssh_keys.push(key.to_string());
        next.ssh_bag_key = sealed_key;
        self.persist_record(&jti, &next)?;
        *record = next;
        Ok(true)
    }

    /// Drop `key` from every JWT record that holds it.
    pub fn unbind_ssh_key(&self, key: &str) -> Result<(), RigError> {
        let mut state = self.lock();
        let holders: Vec<String> = state
            .records
            .iter()
            .filter(|(_, record)| record.ssh_keys.iter().any(|bound| bound == key))
            .map(|(jti, _)| jti.clone())
            .collect();
        for jti in holders {
            let record = state.records.get_mut(&jti).expect("listed above");
            let mut next = record.clone();
            next.ssh_keys.retain(|bound| bound != key);
            if next.ssh_keys.is_empty() {
                next.ssh_bag_key = None;
            }
            self.persist_record(&jti, &next)?;
            *record = next;
        }
        Ok(())
    }

    /// The grant an SSH key logs in with, if a live JWT record holds it, with
    /// the bag key the binding sealed to the runner. A key bound before the
    /// runner kept one logs in without it (an empty bag until the JWT itself
    /// reaches the session); binding it again adds it.
    pub fn ssh_key_token(&self, key: &str) -> Option<Token> {
        let state = self.lock();
        let (jti, record) = state
            .records
            .iter()
            .find(|(_, record)| record.ssh_keys.iter().any(|bound| bound == key))?;
        self.kept_grant(&state, jti, record)
    }

    /// The live JWT `jti`'s grant with the bag key its SSH binding kept, as
    /// a key bound to it logs in with: what a home token's sessions take
    /// their bag from ([`crate::tokens::TokenStore::session_bag`]).
    pub fn owner_grant(&self, jti: &str) -> Option<Token> {
        let state = self.lock();
        let record = state.records.get(jti)?;
        self.kept_grant(&state, jti, record)
    }

    fn kept_grant(&self, state: &State, jti: &str, record: &TokenRecord) -> Option<Token> {
        let mut token = record.grant(jti);
        if token.is_expired(now_millis()) || state.is_revoked(jti) {
            return None;
        }
        token.bag = record.ssh_bag_key.as_deref().and_then(|sealed| {
            let opened = STANDARD
                .decode(sealed.as_bytes())
                .ok()
                .and_then(|bytes| self.keys.unseal(&bytes))
                .and_then(|plain| String::from_utf8(plain).ok());
            if opened.is_none() {
                crate::log::runtime_log(format!(
                    "token {jti}: the bag key kept for its SSH keys does not open; logging in without it"
                ));
            }
            opened.map(BagKey)
        });
        Some(token)
    }
}

const BAG_KEY_HRP: &str = "age-secret-key-";

/// The `bagIdentity` claim for an age identity: its 32 secret bytes,
/// base64url. Half the length of age's bech32 text, which matters in a token
/// that travels in `?token=`.
fn bag_key_claim(identity: &age::x25519::Identity) -> Result<String, RigError> {
    let (_, bytes) = bech32::decode(identity.to_string().expose_secret())
        .map_err(|e| RigError::new(format!("cannot encode a bag key: {e}")))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// The age identity a `bagIdentity` claim names.
fn bag_key_identity(claim: &str) -> Result<age::x25519::Identity, RigError> {
    let invalid = || RigError::new("the token's bag key is invalid");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(claim)
        .map_err(|_| invalid())?;
    if bytes.len() != 32 {
        return Err(invalid());
    }
    let hrp = bech32::Hrp::parse(BAG_KEY_HRP).map_err(|_| invalid())?;
    let text = bech32::encode_upper::<bech32::Bech32>(hrp, &bytes).map_err(|_| invalid())?;
    age::x25519::Identity::from_str(&text).map_err(|_| invalid())
}

fn seal_value(recipient: &age::x25519::Recipient, plain: &[u8]) -> Result<String, RigError> {
    let sealed = age::encrypt(recipient, plain)
        .map_err(|e| RigError::new(format!("cannot encrypt: {e}")))?;
    Ok(STANDARD.encode(sealed))
}

/// An env-var-shaped name: what a bag value becomes in a session.
pub fn valid_secret_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.len() <= 128
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::{TokenSpec, TokenStore};

    struct Runner {
        dir: tempfile::TempDir,
        store: TokenStore,
    }

    fn runner() -> Runner {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path());
        Runner { dir, store }
    }

    fn open(data: &Path) -> TokenStore {
        let runner_dir = data.join("runner");
        let identity =
            Arc::new(rig_core::runner::RunnerIdentity::load_or_create(&runner_dir).unwrap());
        TokenStore::with_durable_file("admin", 60_000, &runner_dir.join("tokens.json"))
            .unwrap()
            .with_jwt(TokenBags::load(identity, &runner_dir).unwrap())
    }

    impl Runner {
        fn bags(&self) -> &TokenBags {
            self.store.jwt().unwrap()
        }
        fn admin(&self) -> Token {
            self.store.validate("admin").unwrap()
        }
        fn mint(&self, minter: &Token, request: MintRequest) -> (String, Token) {
            let minted = self.bags().mint(minter, request).unwrap();
            let token = self.store.validate(&minted.token).expect("validates");
            (minted.token, token)
        }
    }

    fn request(scopes: &[&str]) -> MintRequest {
        MintRequest {
            label: Some("test".into()),
            scopes: Some(scopes.iter().map(|s| s.to_string()).collect()),
            ..MintRequest::default()
        }
    }

    #[test]
    fn an_expiry_in_the_past_is_refused() {
        let r = runner();
        for (ttl_ms, expires_at) in [
            (Some(-1), None),
            (Some(i64::MIN), None),
            (Some(-now_millis()), None),
            (None, Some(-1)),
            (None, Some(1)),
        ] {
            let minted = r.bags().mint(
                &r.admin(),
                MintRequest {
                    ttl_ms,
                    expires_at,
                    ..request(&[scope::ACP])
                },
            );
            assert!(
                matches!(minted, Err(TokenError::Invalid(_))),
                "{ttl_ms:?} {expires_at:?}"
            );
        }
        // Zero is how a caller asks for no expiry.
        let forever = MintRequest {
            ttl_ms: Some(0),
            ..request(&[scope::ACP])
        };
        assert_eq!(r.mint(&r.admin(), forever).1.expires_at, 0);
    }

    #[test]
    fn expired_records_are_pruned_unless_a_session_needs_their_chain() {
        let r = runner();
        // A claim's `exp` is rounded down to the second, so a TTL of a few
        // seconds still validates right after the mint on a loaded machine.
        let short = |label: &str| MintRequest {
            label: Some(label.into()),
            ttl_ms: Some(5_000),
            ..request(&[scope::SESSION_CREATE])
        };
        let (_, gone) = r.mint(&r.admin(), short("gone"));
        let (_, root) = r.mint(
            &r.admin(),
            MintRequest {
                ttl_ms: Some(10_000),
                ..request(&[scope::SESSION_CREATE, scope::TOKENS_MINT])
            },
        );
        let (_, child) = r.mint(&root, short("child"));
        let (_, forever) = r.mint(&r.admin(), request(&[scope::SESSION_CREATE]));
        let (gone, root, child, forever) = (
            gone.jti.unwrap(),
            root.jti.unwrap(),
            child.jti.unwrap(),
            forever.jti.unwrap(),
        );
        r.bags().revoke(&r.admin(), &gone).unwrap();
        let later = now_millis() + 10_000 + EXPIRED_RECORD_GRACE_MS + 1;
        // Not yet past the grace: nothing goes.
        assert!(r
            .bags()
            .prune_expired(now_millis(), EXPIRED_RECORD_GRACE_MS, &BTreeSet::new())
            .unwrap()
            .is_empty());
        // A session made with the child holds the child and its root.
        let held = BTreeSet::from([child.clone()]);
        let pruned = r
            .bags()
            .prune_expired(later, EXPIRED_RECORD_GRACE_MS, &held)
            .unwrap();
        assert_eq!(pruned, vec![gone.clone()]);
        for kept in [&root, &child, &forever] {
            assert!(r.bags().contains(kept), "{kept} kept");
        }
        let tokens = r.dir.path().join("runner/tokens");
        assert!(!tokens.join(format!("{gone}.json")).exists());
        let revoked = std::fs::read_to_string(r.dir.path().join("runner/revoked.json")).unwrap();
        assert!(!revoked.contains(&gone), "the denylist forgets a pruned id");
        // Once no session needs them, the child and its root go too; a token
        // that never expires stays.
        let mut pruned = r
            .bags()
            .prune_expired(later, EXPIRED_RECORD_GRACE_MS, &BTreeSet::new())
            .unwrap();
        pruned.sort();
        let mut want = vec![root, child];
        want.sort();
        assert_eq!(pruned, want);
        assert!(r.bags().contains(&forever));
        // And a restart reads what is left.
        drop(r.store);
        let reopened = open(r.dir.path());
        assert!(reopened.jwt().unwrap().contains(&forever));
    }

    #[test]
    fn a_full_bucket_refuses_to_mint_without_blocking_other_roots() {
        let r = runner();
        let labelled = |label: &str, scopes: &[&str]| MintRequest {
            label: Some(label.into()),
            ..request(scopes)
        };
        let (_, agency) = r.mint(
            &r.admin(),
            labelled("agency", &[scope::TOKENS_MINT, scope::ACP]),
        );
        let (_, other) = r.mint(
            &r.admin(),
            labelled("other", &[scope::TOKENS_MINT, scope::ACP]),
        );
        let (_, control) = r.mint(&r.admin(), labelled("agency/operator-control/s1", &[]));
        // Fill the operator-control family and the other root to the limit.
        {
            let mut state = r.bags().lock();
            let mut filler = state.records[control.jti.as_ref().unwrap()].clone();
            for i in 1..MAX_RECORDS_PER_BUCKET {
                filler.label = format!("agency/operator-control/s{i}x");
                state.records.insert(format!("control-{i}"), filler.clone());
            }
            let mut child = state.records[other.jti.as_ref().unwrap()].clone();
            child.parent = other.jti.clone();
            for i in 0..MAX_RECORDS_PER_BUCKET {
                child.label = format!("child-{i}");
                // Grandchildren count toward the same root.
                if i % 2 == 1 {
                    child.parent = Some(format!("other-child-{}", i - 1));
                } else {
                    child.parent = other.jti.clone();
                }
                state
                    .records
                    .insert(format!("other-child-{i}"), child.clone());
            }
        }
        let refused = |result: Result<MintedJwt, TokenError>| {
            let Err(err) = result else {
                panic!("the mint is refused")
            };
            assert!(err.message().contains("limit"), "{}", err.message());
        };
        refused(
            r.bags()
                .mint(&r.admin(), labelled("agency/operator-control/s2", &[])),
        );
        refused(r.bags().mint(&other, labelled("more", &[scope::ACP])));
        // Agency's role tokens (children of its root) and the administrator's
        // other top-level tokens still mint.
        r.mint(&agency, labelled("agency/reviewer", &[scope::ACP]));
        r.mint(&r.admin(), labelled("hosted/gh-1", &[scope::ACP]));
        r.mint(&r.admin(), labelled("agency2", &[scope::TOKENS_MINT]));
    }

    #[test]
    fn a_minted_token_validates_with_its_claims() {
        let r = runner();
        let (raw, token) = r.mint(
            &r.admin(),
            MintRequest {
                agents: Some(vec!["reviewer".into()]),
                ttl_ms: Some(60_000),
                ..request(&[scope::SESSION_CREATE, scope::ACP])
            },
        );
        assert!(crate::jwt::looks_like_jwt(&raw));
        assert!(token.allows(scope::SESSION_CREATE));
        assert!(!token.allows(scope::GIT));
        assert!(!token.is_administrative());
        assert!(token.admits_agent("reviewer"));
        assert!(token.admits_agent("ghcr.io/acme/reviewer:1"));
        assert!(!token.admits_agent("coder"));
        assert!(token.expires_at > now_millis());
        assert!(token.jti.is_some() && token.bag.is_some());
        // The record never holds the token or its bag key.
        let text = std::fs::read_to_string(
            r.dir
                .path()
                .join(format!("runner/tokens/{}.json", token.jti.unwrap())),
        )
        .unwrap();
        assert!(!text.contains(&raw));
        assert!(!text.contains(&token.bag.clone().unwrap().0));
    }

    #[test]
    fn only_the_administrator_mints_a_token_that_manages_sessions() {
        let r = runner();
        let manages = |scopes: &[&str], keys: &[&str]| MintRequest {
            manages: Some(keys.iter().map(|k| k.to_string()).collect()),
            ..request(scopes)
        };
        let (_, control) = r.mint(&r.admin(), manages(&[], &["label:agency"]));
        assert_eq!(control.manages, vec!["label:agency".to_string()]);
        assert!(control.scopes.is_empty() && !control.is_administrative());
        // It holds no scope, names label: keys only, and no other token mints it.
        assert!(matches!(
            r.bags()
                .mint(&r.admin(), manages(&[scope::ACP], &["label:agency"])),
            Err(TokenError::Invalid(_))
        ));
        assert!(matches!(
            r.bags().mint(&r.admin(), manages(&[], &["operator"])),
            Err(TokenError::Invalid(_))
        ));
        let (_, minter) = r.mint(&r.admin(), request(&[scope::TOKENS_MINT, scope::ACP]));
        assert!(matches!(
            r.bags().mint(&minter, manages(&[], &["label:agency"])),
            Err(TokenError::Forbidden(_))
        ));
    }

    #[test]
    fn a_managing_token_reaches_only_its_tenants_sessions() {
        let control = Token {
            manages: vec!["token:abc".into()],
            ..Token::default()
        };
        let theirs = crate::session::SessionRecord {
            creator_token: Some("abc".into()),
            ..Default::default()
        };
        let other = crate::session::SessionRecord {
            creator_token: Some("def".into()),
            ..Default::default()
        };
        let operator = crate::session::SessionRecord::default();
        assert!(control.manages_session(&theirs));
        assert!(!control.manages_session(&other));
        assert!(!control.manages_session(&operator));
        assert!(
            !control.reaches_session(&theirs),
            "it manages, it never enters"
        );
        let bound = Token {
            session_id: Some("s".into()),
            ..control.clone()
        };
        assert!(!bound.manages_session(&theirs));
    }

    #[test]
    fn a_token_acts_for_its_chain_and_its_roots_label() {
        let r = runner();
        let (_, root) = r.mint(
            &r.admin(),
            MintRequest {
                label: Some("agency".into()),
                ..request(&[scope::SESSION_CREATE, scope::TOKENS_MINT])
            },
        );
        let (_, child) = r.mint(
            &root,
            MintRequest {
                label: Some("agency/developer".into()),
                ..request(&[scope::SESSION_CREATE])
            },
        );
        let (root_id, child_id) = (root.jti.clone().unwrap(), child.jti.clone().unwrap());
        let tree = r.bags().tree();
        // A child picks its own label, never its root's: only the root's
        // label counts.
        assert_eq!(
            tree.tenants_of(&child_id),
            [
                format!("jwt:{child_id}"),
                format!("jwt:{root_id}"),
                "label:agency".to_string()
            ]
        );
        assert!(tree.tenants_of("unknown").is_empty());
        let (_, admin_jwt) = r.mint(&r.admin(), request(&[scope::ALL]));
        assert!(tree
            .tenants_of(admin_jwt.jti.as_deref().unwrap())
            .contains(&"operator".to_string()));
        r.bags().revoke(&r.admin(), &root_id).unwrap();
        assert!(tree.tenants_of(&child_id).is_empty());
    }

    #[test]
    fn an_expired_token_is_refused() {
        let r = runner();
        let asked = std::time::Instant::now();
        let minted = r
            .bags()
            .mint(
                &r.admin(),
                MintRequest {
                    ttl_ms: Some(1_500),
                    ..request(&[scope::ACP])
                },
            )
            .unwrap();
        // A busy runner can take longer than the token lives to get here.
        let valid = r.store.validate(&minted.token).is_some();
        assert!(valid || asked.elapsed().as_millis() >= 1_500);
        std::thread::sleep(std::time::Duration::from_millis(1_600));
        assert!(r.store.validate(&minted.token).is_none());
        assert!(matches!(
            r.bags().mint(
                &r.admin(),
                MintRequest {
                    expires_at: Some(1),
                    ..request(&[scope::ACP])
                }
            ),
            Err(TokenError::Invalid(_))
        ));
    }

    #[test]
    fn a_token_from_another_runner_or_without_a_record_is_refused() {
        let a = runner();
        let b = runner();
        let minted = a.bags().mint(&a.admin(), request(&[scope::ACP])).unwrap();
        assert!(b.store.validate(&minted.token).is_none());
        std::fs::remove_file(
            a.dir
                .path()
                .join(format!("runner/tokens/{}.json", minted.jti)),
        )
        .unwrap();
        let restarted = open(a.dir.path());
        assert!(restarted.validate(&minted.token).is_none());
    }

    #[test]
    fn revoking_a_token_revokes_its_descendants_across_a_restart() {
        let r = runner();
        let (_, root) = r.mint(
            &r.admin(),
            request(&[scope::TOKENS_MINT, scope::ACP, scope::SESSION_CREATE]),
        );
        let (child_raw, child) = r.mint(&root, request(&[scope::TOKENS_MINT, scope::ACP]));
        let (grand_raw, _) = r.mint(&child, request(&[scope::ACP]));
        let (sibling_raw, _) = r.mint(&root, request(&[scope::ACP]));

        // A child cannot revoke its parent.
        assert!(matches!(
            r.bags().revoke(&child, root.jti.as_deref().unwrap()),
            Err(TokenError::Forbidden(_))
        ));
        let gone = r
            .bags()
            .revoke(&root, child.jti.as_deref().unwrap())
            .unwrap();
        assert_eq!(gone.len(), 2);
        assert!(r.store.validate(&child_raw).is_none());
        assert!(r.store.validate(&grand_raw).is_none());
        assert!(r.store.validate(&sibling_raw).is_some());

        let restarted = open(r.dir.path());
        assert!(restarted.validate(&grand_raw).is_none());
        assert!(restarted.validate(&sibling_raw).is_some());
        // Revoking the root takes the sibling too.
        let admin = restarted.validate("admin").unwrap();
        restarted
            .jwt()
            .unwrap()
            .revoke(&admin, root.jti.as_deref().unwrap())
            .unwrap();
        assert!(restarted.validate(&sibling_raw).is_none());
    }

    #[test]
    fn a_replacement_takes_the_bag_and_revokes_the_old_token() {
        let r = runner();
        let (old_raw, old) = r.mint(&r.admin(), request(&[scope::ACP]));
        let old_jti = old.jti.clone().unwrap();
        r.bags()
            .set_secret(&r.admin(), &old_jti, "KEPT", "kept-value")
            .unwrap();
        let replaces = |raw: &str| MintRequest {
            replaces: Some(ReplacedToken(raw.to_string())),
            ..request(&[scope::ACP, scope::SESSION_CREATE])
        };

        // Only the administrator replaces.
        let (_, minter) = r.mint(
            &r.admin(),
            request(&[scope::TOKENS_MINT, scope::ACP, scope::SESSION_CREATE]),
        );
        assert!(matches!(
            r.bags().mint(&minter, replaces(&old_raw)),
            Err(TokenError::Forbidden(_))
        ));
        assert!(r.store.validate(&old_raw).is_some());

        // An SSH key bound to the old token moves with it.
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKeyOfTheT3Box box";
        assert!(r.bags().bind_ssh_key(&old_raw, key).unwrap());

        let minted = r.bags().mint(&r.admin(), replaces(&old_raw)).unwrap();
        assert_eq!(minted.replaced.as_deref(), Some(old_jti.as_str()));
        assert_eq!(minted.revoked, vec![old_jti.clone()]);
        assert!(
            r.store.validate(&old_raw).is_none(),
            "the old token is revoked"
        );
        let new = r.store.validate(&minted.token).expect("validates");
        assert_eq!(r.bags().bag_values(&new).unwrap()["KEPT"], "kept-value");
        let by_key = r.bags().ssh_key_token(key).expect("the key logs in");
        assert_eq!(by_key.jti, new.jti);
        assert_eq!(by_key.bag, new.bag, "with the new token's bag key");

        // A revoked token still names its id; its emptied bag copies nothing.
        let again = r.bags().mint(&r.admin(), replaces(&old_raw)).unwrap();
        assert_eq!(again.replaced.as_deref(), Some(old_jti.as_str()));
        let again_token = r.store.validate(&again.token).unwrap();
        assert!(r.bags().bag_values(&again_token).unwrap().is_empty());

        // Another runner's token, or no token at all, replaces nothing.
        let other = runner();
        let foreign = other
            .bags()
            .mint(&other.admin(), request(&[scope::ACP]))
            .unwrap();
        for raw in [foreign.token.as_str(), "not-a-token"] {
            let minted = r.bags().mint(&r.admin(), replaces(raw)).unwrap();
            assert_eq!(minted.replaced, None);
        }
        assert!(other.store.validate(&foreign.token).is_some());
    }

    #[test]
    fn a_child_never_exceeds_its_parent() {
        let r = runner();
        let (_, parent) = r.mint(
            &r.admin(),
            MintRequest {
                agents: Some(vec!["reviewer".into(), "coder".into()]),
                ttl_ms: Some(3_600_000),
                ..request(&[scope::TOKENS_MINT, scope::ACP, scope::SESSION_CREATE])
            },
        );
        let refuse = |request: MintRequest| {
            assert!(
                matches!(
                    r.bags().mint(&parent, request.clone()),
                    Err(TokenError::Forbidden(_))
                ),
                "{request:?}"
            );
        };
        refuse(request(&[scope::GIT]));
        refuse(request(&[scope::ALL]));
        refuse(MintRequest {
            agents: Some(vec!["deployer".into()]),
            ..request(&[scope::ACP])
        });
        refuse(MintRequest {
            ttl_ms: Some(7_200_000),
            ..request(&[scope::ACP])
        });
        assert!(matches!(
            r.bags().mint(&parent, request(&["not-a-scope"])),
            Err(TokenError::Invalid(_))
        ));

        // Omitted limits inherit the parent's.
        let (_, child) = r.mint(&parent, request(&[scope::ACP]));
        assert_eq!(child.agents, parent.agents);
        assert_eq!(child.expires_at, parent.expires_at);
        let (_, narrower) = r.mint(
            &parent,
            MintRequest {
                agents: Some(vec!["coder".into()]),
                ..request(&[scope::ACP])
            },
        );
        assert!(narrower.admits_agent("coder") && !narrower.admits_agent("reviewer"));

        // Without tokens:mint a token mints nothing.
        assert!(matches!(
            r.bags().mint(&child, request(&[scope::ACP])),
            Err(TokenError::Forbidden(_))
        ));
        // Neither does an opaque token that holds the scope.
        let opaque = r
            .store
            .mint(TokenSpec {
                session_id: None,
                scopes: vec![scope::TOKENS_MINT.into(), scope::ACP.into()],
                ttl_ms: 60_000,
                one_time: false,
            })
            .record;
        assert!(matches!(
            r.bags().mint(&opaque, request(&[scope::ACP])),
            Err(TokenError::Forbidden(_))
        ));
    }

    #[test]
    fn a_session_token_mints_only_for_its_session() {
        let r = runner();
        let (_, bound) = r.mint(
            &r.admin(),
            MintRequest {
                session_id: Some("s1".into()),
                ..request(&[scope::TOKENS_MINT, scope::ACP])
            },
        );
        let (_, child) = r.mint(&bound, request(&[scope::ACP]));
        assert_eq!(child.session_id.as_deref(), Some("s1"));
        assert!(matches!(
            r.bags().mint(
                &bound,
                MintRequest {
                    session_id: Some("s2".into()),
                    ..request(&[scope::ACP])
                }
            ),
            Err(TokenError::Forbidden(_))
        ));
    }

    #[test]
    fn names_are_listed_and_values_open_only_with_the_token() {
        let r = runner();
        let (_, token) = r.mint(&r.admin(), request(&[scope::SECRETS_WRITE]));
        let jti = token.jti.clone().unwrap();
        r.bags()
            .set_secret(&r.admin(), &jti, "GITLAB_TOKEN", "glpat-very-secret")
            .unwrap();
        r.bags()
            .set_secret(&token, &jti, "CODEX_AUTH", "{\"auth\":\"x-secret\"}")
            .unwrap();
        assert!(matches!(
            r.bags().set_secret(&token, &jti, "1BAD", "x"),
            Err(TokenError::Invalid(_))
        ));

        let view = r.bags().show(&token, &jti).unwrap();
        assert_eq!(view.secrets, vec!["CODEX_AUTH", "GITLAB_TOKEN"]);
        let listed = serde_json::to_string(&r.bags().list(&r.admin())).unwrap();
        assert!(listed.contains("GITLAB_TOKEN"));
        assert!(!listed.contains("glpat-very-secret"));
        assert!(!format!("{:?}", r.bags().lock().records).contains("glpat"));

        let values = r.bags().bag_values(&token).unwrap();
        assert_eq!(values["GITLAB_TOKEN"], "glpat-very-secret");

        assert!(r.bags().unset_secret(&token, &jti, "CODEX_AUTH").unwrap());
        assert!(!r.bags().unset_secret(&token, &jti, "CODEX_AUTH").unwrap());
        assert_eq!(r.bags().bag_values(&token).unwrap().len(), 1);
    }

    #[test]
    fn the_data_directory_alone_opens_no_bag() {
        let r = runner();
        let (_, token) = r.mint(&r.admin(), request(&[scope::ACP]));
        let jti = token.jti.clone().unwrap();
        r.bags()
            .set_secret(&r.admin(), &jti, "GITLAB_TOKEN", "glpat-very-secret")
            .unwrap();
        // Everything on disk, runner identity included, without the token.
        let mut on_disk = String::new();
        for entry in walk(r.dir.path()) {
            on_disk.push_str(&String::from_utf8_lossy(&std::fs::read(entry).unwrap()));
        }
        assert!(!on_disk.contains("glpat-very-secret"));
        // The runner's own key does not open a value either.
        let record = r.bags().lock().records[&jti].clone();
        let sealed = STANDARD.decode(&record.secrets["GITLAB_TOKEN"]).unwrap();
        let identity =
            rig_core::runner::RunnerIdentity::load_or_create(&r.dir.path().join("runner")).unwrap();
        assert!(identity.open(&sealed).is_err());
        // A token's grant without its bag key (an SSH login) reads nothing.
        let without_key = Token {
            bag: None,
            ..token.clone()
        };
        assert!(r.bags().bag_values(&without_key).unwrap().is_empty());
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
        out
    }

    #[test]
    fn secrets_write_reaches_only_self_and_descendants() {
        let r = runner();
        let (_, parent) = r.mint(
            &r.admin(),
            request(&[scope::TOKENS_MINT, scope::SECRETS_WRITE, scope::ACP]),
        );
        let (_, child) = r.mint(&parent, request(&[scope::SECRETS_WRITE, scope::ACP]));
        let (_, stranger) = r.mint(&r.admin(), request(&[scope::SECRETS_WRITE]));
        let child_jti = child.jti.clone().unwrap();
        let parent_jti = parent.jti.clone().unwrap();
        r.bags()
            .set_secret(&parent, &child_jti, "A", "from-parent")
            .unwrap();
        assert!(matches!(
            r.bags().set_secret(&child, &parent_jti, "A", "x"),
            Err(TokenError::Forbidden(_))
        ));
        assert!(matches!(
            r.bags().set_secret(&stranger, &child_jti, "A", "x"),
            Err(TokenError::Forbidden(_))
        ));
        let (_, reader) = r.mint(&r.admin(), request(&[scope::ACP]));
        let reader_jti = reader.jti.clone().unwrap();
        assert!(matches!(
            r.bags().set_secret(&reader, &reader_jti, "A", "x"),
            Err(TokenError::Forbidden(_))
        ));
        assert_eq!(r.bags().list(&parent).len(), 2);
        assert_eq!(r.bags().list(&child).len(), 1);
        assert!(matches!(
            r.bags().show(&child, &parent_jti),
            Err(TokenError::Forbidden(_))
        ));
    }

    #[test]
    fn a_child_starts_with_a_copy_of_its_parents_bag() {
        let r = runner();
        let (_, parent) = r.mint(
            &r.admin(),
            request(&[scope::TOKENS_MINT, scope::SECRETS_WRITE, scope::ACP]),
        );
        let parent_jti = parent.jti.clone().unwrap();
        r.bags()
            .set_secret(&parent, &parent_jti, "GITLAB_TOKEN", "glpat-parent")
            .unwrap();
        let (_, copied) = r.mint(&parent, request(&[scope::ACP]));
        let (_, empty) = r.mint(
            &parent,
            MintRequest {
                copy_bag: Some(false),
                ..request(&[scope::ACP])
            },
        );
        assert_eq!(
            r.bags().bag_values(&copied).unwrap()["GITLAB_TOKEN"],
            "glpat-parent"
        );
        assert!(r.bags().bag_values(&empty).unwrap().is_empty());
        // Independent afterwards.
        r.bags()
            .set_secret(&parent, &parent_jti, "GITLAB_TOKEN", "glpat-rotated")
            .unwrap();
        assert_eq!(
            r.bags().bag_values(&copied).unwrap()["GITLAB_TOKEN"],
            "glpat-parent"
        );
        // The parent's key does not open the child's copy.
        let crossed = Token {
            jti: copied.jti.clone(),
            ..parent.clone()
        };
        assert!(r.bags().bag_values(&crossed).unwrap().is_empty());
    }

    #[test]
    fn an_ssh_key_bound_to_a_jwt_logs_in_until_it_is_revoked() {
        let r = runner();
        let (raw, token) = r.mint(&r.admin(), request(&[scope::ACP]));
        let jti = token.jti.clone().unwrap();
        r.bags()
            .set_secret(&r.admin(), &jti, "GITLAB_TOKEN", "glpat-over-ssh")
            .unwrap();
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExample me@laptop";
        assert!(r.store.bind_ssh_key(&raw, key, "laptop").unwrap());
        let restarted = open(r.dir.path());
        let grant = restarted.ssh_key_token(key).unwrap();
        assert_eq!(grant.jti, token.jti);
        // The binding kept the bag key, sealed to the runner: a session the
        // key creates gets the bag.
        assert_eq!(grant.bag, token.bag);
        assert_eq!(
            restarted.creation_bag(&grant).unwrap().unwrap().values["GITLAB_TOKEN"],
            "glpat-over-ssh"
        );
        let admin = restarted.validate("admin").unwrap();
        restarted
            .jwt()
            .unwrap()
            .revoke(&admin, token.jti.as_deref().unwrap())
            .unwrap();
        assert!(restarted.ssh_key_token(key).is_none());
        let record = restarted.jwt().unwrap().lock().records[&jti].clone();
        assert!(record.ssh_bag_key.is_none() && record.ssh_keys.is_empty());
    }

    /// The runner keeps a token's bag key only while an SSH key is bound to
    /// it, sealed to the runner key: with the runner identity, the data
    /// directory then opens that token's bag (the ADR's threat model), and
    /// no other.
    #[test]
    fn the_bag_key_kept_for_ssh_keys_goes_with_the_last_key() {
        let r = runner();
        let (raw, token) = r.mint(&r.admin(), request(&[scope::ACP]));
        let jti = token.jti.clone().unwrap();
        let (_, other) = r.mint(&r.admin(), request(&[scope::ACP]));
        let other_jti = other.jti.clone().unwrap();
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExample me@laptop";
        let second = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAISecondSecondSecondSecondSe me@desk";
        assert!(r.store.bind_ssh_key(&raw, key, "laptop").unwrap());
        assert!(r.store.bind_ssh_key(&raw, second, "desk").unwrap());

        let record = r.bags().lock().records[&jti].clone();
        let sealed = STANDARD
            .decode(record.ssh_bag_key.as_deref().expect("kept for the keys"))
            .unwrap();
        let identity =
            rig_core::runner::RunnerIdentity::load_or_create(&r.dir.path().join("runner")).unwrap();
        let opened = String::from_utf8(identity.open(&sealed).unwrap()).unwrap();
        assert_eq!(Some(BagKey(opened)), token.bag);
        assert!(r.bags().lock().records[&other_jti].ssh_bag_key.is_none());

        // One key goes: the other still logs in with the bag key.
        r.bags()
            .unbind_ssh_key(&crate::tokens::normalize_ssh_key(key).unwrap())
            .unwrap();
        assert!(r.store.ssh_key_token(second).unwrap().bag.is_some());
        // The last key goes, and the bag key with it. A key moved to an
        // opaque token unbinds it from the JWT the same way.
        let opaque = r
            .store
            .mint_durable(
                TokenSpec {
                    session_id: None,
                    scopes: vec![scope::ACP.into()],
                    ttl_ms: 0,
                    one_time: false,
                },
                "desk",
            )
            .unwrap();
        assert!(r.store.bind_ssh_key(&opaque.token, second, "desk").unwrap());
        let record = r.bags().lock().records[&jti].clone();
        assert!(record.ssh_keys.is_empty());
        assert!(record.ssh_bag_key.is_none());
    }

    #[test]
    fn opaque_tokens_are_unchanged() {
        let r = runner();
        let minted = r
            .store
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
        let token = r.store.validate(&minted.token).unwrap();
        assert!(token.jti.is_none() && token.bag.is_none() && token.agents.is_none());
        assert!(token.admits_agent("anything"));
        assert!(r.bags().list(&r.admin()).is_empty());
    }

    fn session(token_jti: Option<&str>, creator: Option<&str>) -> crate::session::SessionRecord {
        crate::session::SessionRecord {
            id: uuid::Uuid::new_v4().to_string(),
            token_jti: token_jti.map(str::to_string),
            creator_token: creator.map(str::to_string),
            ..Default::default()
        }
    }

    /// A home token acts as its JWT owner: the owner's agents, sessions and
    /// bag, the narrow scopes, no minting, and the owner's revocation.
    #[test]
    fn a_home_token_delegates_to_its_jwt_owner() {
        let r = runner();
        let (_, owner) = r.mint(
            &r.admin(),
            MintRequest {
                agents: Some(vec!["t3-env".into(), "claude-code".into()]),
                ..request(&[scope::SESSION_CREATE, scope::ACP, scope::TOKENS_MINT])
            },
        );
        let owner_jti = owner.jti.clone().unwrap();
        let minted = r.bags().mint_delegate(&owner_jti, "t3-env home").unwrap();
        let home = r.store.validate(&minted.token).expect("validates");
        assert_eq!(home.delegate_of(), Some(owner_jti.as_str()));
        assert_eq!(home.owner_id().as_deref(), Some(owner_jti.as_str()));
        assert!(home.allows(scope::ACP) && home.allows(scope::SESSION_CREATE));
        assert!(home.allows(scope::UPLOAD));
        assert!(!home.allows(scope::TOKENS_MINT) && !home.is_administrative());
        assert_eq!(home.agents, owner.agents);
        assert_eq!(home.expires_at, 0);

        assert!(home.reaches_session(&session(Some(&owner_jti), None)));
        assert!(!home.reaches_session(&session(Some("someone-else"), None)));
        assert!(!home.reaches_session(&session(None, None)));
        assert_eq!(
            home.creator_token(),
            None,
            "a JWT owner owns through its bag"
        );

        let refused = r.bags().mint(&home, request(&[scope::ACP])).unwrap_err();
        assert!(
            refused.message().contains("cannot mint"),
            "{}",
            refused.message()
        );
        assert!(!r
            .bags()
            .bind_ssh_key(&minted.token, "ssh-ed25519 AAAA home")
            .unwrap());

        r.bags().revoke(&r.admin(), &owner_jti).unwrap();
        assert!(
            r.store.validate(&minted.token).is_none(),
            "revoked with its owner"
        );
        assert!(r.bags().mint_delegate(&owner_jti, "again").is_err());
    }

    /// A home token's sessions get the owner's bag, opened with the key the
    /// owner's SSH binding kept.
    #[test]
    fn a_home_tokens_sessions_get_the_owners_bag() {
        let r = runner();
        let minted = r
            .bags()
            .mint(&r.admin(), request(&[scope::SESSION_CREATE, scope::ACP]))
            .unwrap();
        r.bags()
            .set_secret(&r.admin(), &minted.jti, "GITLAB_TOKEN", "glpat-owner")
            .unwrap();
        let home = r.bags().mint_delegate(&minted.jti, "home").unwrap();
        let home = r.store.validate(&home.token).unwrap();
        // Before a key binding the bag key is not at hand: an empty bag that
        // the owner still owns.
        let bag = r.store.creation_bag(&home).unwrap().unwrap();
        assert_eq!(bag.jti, minted.jti);
        assert!(bag.values.is_empty());
        assert!(r
            .bags()
            .bind_ssh_key(&minted.token, "ssh-ed25519 AAAA owner")
            .unwrap());
        let bag = r.store.creation_bag(&home).unwrap().unwrap();
        assert_eq!(bag.jti, minted.jti);
        assert_eq!(bag.values["GITLAB_TOKEN"], "glpat-owner");
    }

    /// An opaque owner (a runner login, a connect link) and the
    /// administrative one.
    #[test]
    fn a_home_token_of_an_opaque_or_admin_owner() {
        let r = runner();
        let login = r
            .store
            .mint_durable(
                TokenSpec {
                    session_id: None,
                    scopes: vec![scope::SESSION_CREATE.into(), scope::ACP.into()],
                    ttl_ms: 0,
                    one_time: false,
                },
                "laptop",
            )
            .unwrap();
        let id = login.record.opaque_id.clone().unwrap();
        let home = r.bags().mint_delegate(&id, "home").unwrap();
        let token = r.store.validate(&home.token).unwrap();
        assert_eq!(token.creator_token().as_deref(), Some(id.as_str()));
        assert!(token.reaches_session(&session(None, Some(&id))));
        assert!(!token.reaches_session(&session(None, Some("0000000000000000"))));
        assert!(r.store.creation_bag(&token).unwrap().is_none());
        r.store.revoke_durable(&id).unwrap();
        assert!(
            r.store.validate(&home.token).is_none(),
            "revoked with its owner"
        );

        let admin_home = r
            .bags()
            .mint_delegate(crate::tokens::ADMIN_OWNER, "home")
            .unwrap();
        let token = r.store.validate(&admin_home.token).unwrap();
        assert!(!token.is_administrative());
        // The administrative owner lends its home token nothing of the
        // runner: it reaches and owns only what it creates itself.
        assert!(!token.reaches_session(&session(Some("anyone"), None)));
        assert!(!token.reaches_session(&session(None, None)));
        assert!(token.reaches_session(&session(Some(&admin_home.jti), None)));
        // A runner that lists tenants lends it theirs and nobody else's.
        let store = open(r.dir.path())
            .with_admin_home_tenants(vec!["operator".into(), "trigger:slack".into()]);
        let listed = store.validate(&admin_home.token).unwrap();
        assert!(listed.reaches_session(&session(None, None)), "operator");
        assert!(listed.reaches_session(&session(Some(&admin_home.jti), None)));
        assert!(!listed.reaches_session(&session(Some("anyone"), None)));
        assert!(!listed.reaches_session(&session(None, Some(&id))));
        let mut by_trigger = session(None, None);
        by_trigger.trigger_key = Some("slack".into());
        assert!(listed.reaches_session(&by_trigger));
        by_trigger.trigger_key = Some("other".into());
        assert!(!listed.reaches_session(&by_trigger));
        let mut home = session(None, None);
        home.home_token_jti = Some("some-home".into());
        assert!(!listed.reaches_session(&home), "never into a home");

        assert_eq!(token.creator_token(), None);
        let bag = r.store.creation_bag(&token).unwrap().expect("its own bag");
        assert_eq!(bag.jti, admin_home.jti);
        assert_eq!(
            token.owner_id().as_deref(),
            Some(crate::tokens::ADMIN_OWNER)
        );
    }
}

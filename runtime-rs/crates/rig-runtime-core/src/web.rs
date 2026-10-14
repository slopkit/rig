//! Web helpers for the hosted UI: session tokens + one-time login tickets,
//! token cookie, sizes, uptime, start-agent options, avatars, and per-session
//! memory.
//!
//! Ported from `runtime/src/web/*.ts` and `rig/src/lib/avatar.ts`.

use std::collections::HashMap;
use std::path::Path;

use rig_core::core::card::{CardSecret, RepoCatalogEntry};
use rig_core::core::image_ref::ImageKind;
use rig_core::registry::local_images::open_rig_db;

pub const TOKEN_COOKIE: &str = "rig-runtime-token";

/// A session-scoped bearer capability: reusable until it expires. The runtime
/// hands one to a browser (or any caller) so it can reach exactly one session
/// without the global runtime token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionToken {
    pub session_id: String,
    pub scopes: Vec<String>,
    /// Expiry in Unix milliseconds.
    pub expires_at: i64,
}

impl SessionToken {
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }

    pub fn is_expired(&self, now_ms: i64) -> bool {
        now_ms >= self.expires_at
    }
}

/// A freshly minted token plus the record it was stored under. Returning one
/// value keeps the opaque secret and its scope/expiry from travelling as a
/// loose pair.
#[derive(Debug, Clone)]
pub struct MintedSessionToken {
    pub token: String,
    pub session: SessionToken,
}

enum TokenEntry {
    /// Strictly one-time admission (the built-in UI's login link).
    LoginTicket { expires_at: i64 },
    /// Reusable until `expires_at`.
    Session(SessionToken),
}

/// One store for every short-lived credential the runtime issues: reusable
/// session tokens and strictly one-time login tickets. Keeping them together
/// means there is one place to reason about expiry and revocation.
pub struct SessionTokenStore {
    entries: std::sync::Mutex<HashMap<String, TokenEntry>>,
    login_ttl_ms: i64,
}

impl SessionTokenStore {
    /// Recommended default lifetime for a session token (5 minutes).
    pub const DEFAULT_SESSION_TTL_MS: i64 = 5 * 60 * 1000;
    /// Upper bound callers may request for a session token (1 hour).
    pub const MAX_SESSION_TTL_MS: i64 = 60 * 60 * 1000;

    pub fn new(login_ttl_ms: i64) -> Self {
        Self {
            entries: std::sync::Mutex::new(HashMap::new()),
            login_ttl_ms,
        }
    }

    /// Issue a strictly one-time login ticket (the CLI prints it on a link).
    pub fn issue_login_ticket(&self) -> String {
        let token = random_token();
        let expires_at = now_ms() + self.login_ttl_ms;
        self.entries
            .lock()
            .expect("session tokens")
            .insert(token.clone(), TokenEntry::LoginTicket { expires_at });
        token
    }

    /// Redeem a login ticket. Consumes it whether or not it had expired.
    pub fn redeem_login_ticket(&self, token: &str) -> bool {
        let entry = self.entries.lock().expect("session tokens").remove(token);
        matches!(entry, Some(TokenEntry::LoginTicket { expires_at }) if now_ms() < expires_at)
    }

    /// Mint a reusable, session-scoped token. `ttl_ms` is not clamped here so
    /// tests can mint an already-expired token; the HTTP layer clamps.
    pub fn mint_session_token(
        &self,
        session_id: &str,
        scopes: Vec<String>,
        ttl_ms: i64,
    ) -> MintedSessionToken {
        let token = random_token();
        let session = SessionToken {
            session_id: session_id.to_string(),
            scopes,
            expires_at: now_ms() + ttl_ms,
        };
        self.entries
            .lock()
            .expect("session tokens")
            .insert(token.clone(), TokenEntry::Session(session.clone()));
        MintedSessionToken { token, session }
    }

    /// Look up a live session token. Login tickets and expired tokens are
    /// rejected (and an expired entry is pruned).
    pub fn validate_session_token(&self, token: &str) -> Option<SessionToken> {
        let mut entries = self.entries.lock().expect("session tokens");
        match entries.get(token) {
            Some(TokenEntry::Session(entry)) if !entry.is_expired(now_ms()) => Some(entry.clone()),
            Some(TokenEntry::Session(_)) => {
                entries.remove(token);
                None
            }
            _ => None,
        }
    }

    /// Drop every session token bound to `session_id`. Returns how many were
    /// removed. Login tickets are untouched.
    pub fn revoke_session(&self, session_id: &str) -> usize {
        self.retain_sessions(|id| id != session_id)
    }

    /// Drop session tokens whose session is not in `keep` (used when a session
    /// ends via the lifecycle reaper). Returns how many were removed.
    pub fn retain_sessions(&self, keep: impl Fn(&str) -> bool) -> usize {
        let mut entries = self.entries.lock().expect("session tokens");
        let before = entries.len();
        entries.retain(|_, entry| match entry {
            TokenEntry::Session(t) => keep(&t.session_id),
            TokenEntry::LoginTicket { .. } => true,
        });
        before - entries.len()
    }
}

impl Default for SessionTokenStore {
    fn default() -> Self {
        Self::new(15 * 60 * 1000)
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

/// Read a named cookie from a Cookie header.
pub fn read_cookie(header: Option<&str>, name: &str) -> Option<String> {
    let header = header?;
    for part in header.split(';') {
        let Some(index) = part.find('=') else {
            continue;
        };
        if part[..index].trim() != name {
            continue;
        }
        let raw = part[index + 1..].trim();
        if raw.is_empty() {
            return None;
        }
        return Some(percent_decode(raw));
    }
    None
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&raw[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// HttpOnly Set-Cookie for the page API token. Empty token clears the cookie.
pub fn token_cookie_header(token: &str, secure: bool) -> String {
    let mut flags = vec!["Path=/", "HttpOnly", "SameSite=Lax"];
    if secure {
        flags.push("Secure");
    }
    if token.is_empty() {
        format!("{TOKEN_COOKIE}=; {}; Max-Age=0", flags.join("; "))
    } else {
        format!(
            "{TOKEN_COOKIE}={}; {}; Max-Age=31536000",
            percent_encode(token),
            flags.join("; ")
        )
    }
}

/// Apparent file size of a tree. Skips symlinks so nix store links are not followed.
pub fn directory_size_bytes(dir: &Path) -> Option<u64> {
    let meta = std::fs::symlink_metadata(dir).ok()?;
    let mut total = 0u64;
    walk_size(dir, &mut total);
    let _ = meta;
    Some(total)
}

fn walk_size(path: &Path, total: &mut u64) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_file() {
        *total += meta.len();
        return;
    }
    if !meta.is_dir() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            walk_size(&entry.path(), total);
        }
    }
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn format_uptime(created_at: &str, now_ms: i64) -> String {
    let Ok(created) = chrono::DateTime::parse_from_rfc3339(created_at) else {
        return "—".to_string();
    };
    let seconds = ((now_ms - created.timestamp_millis()) / 1000).max(0);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    let rest = minutes % 60;
    if rest == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {rest}m")
    }
}

pub fn format_uptime_now(created_at: &str) -> String {
    format_uptime(created_at, now_ms())
}

/// Deterministic geometric avatar when no generated PNG exists.
pub fn svg_avatar(name: &str) -> Vec<u8> {
    let mut h: i32 = 0;
    for ch in name.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(ch as i32);
    }
    let hue = (h as i64).unsigned_abs() % 360;
    let svg = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 128 128\">\n  \
<rect width=\"128\" height=\"128\" fill=\"#11100c\"/>\n  \
<circle cx=\"64\" cy=\"64\" r=\"40\" fill=\"hsl({hue} 42% 42%)\"/>\n  \
<rect x=\"28\" y=\"54\" width=\"72\" height=\"20\" rx=\"6\" fill=\"hsl({} 50% 62%)\"/>\n\
</svg>",
        (hue + 40) % 360
    );
    svg.into_bytes()
}

/// Sum VmRSS of processes whose mount namespace binds `home_dir`.
pub fn session_rss_bytes(home_dir: &str, proc_root: &str) -> Option<u64> {
    let mut total = 0u64;
    let mut found = false;
    let entries = std::fs::read_dir(proc_root).ok()?;
    for entry in entries.flatten() {
        let pid = entry.file_name();
        let pid = pid.to_string_lossy();
        if !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(mountinfo) = std::fs::read_to_string(entry.path().join("mountinfo")) else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            continue;
        };
        if !mountinfo_has_home(&mountinfo, home_dir) {
            continue;
        }
        let Some(rss) = parse_vm_rss(&status) else {
            continue;
        };
        total += rss;
        found = true;
    }
    found.then_some(total)
}

fn mountinfo_has_home(mountinfo: &str, home_dir: &str) -> bool {
    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        if fields.len() > 4 && (fields[3] == home_dir || fields[4] == home_dir) {
            return true;
        }
    }
    false
}

fn parse_vm_rss(status: &str) -> Option<u64> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct StartAgentOption {
    pub name: String,
    pub tag: String,
    pub image: String,
    pub avatar_src: String,
    pub description: String,
    /// True when a row in the local `images` table backs this option; false when
    /// only a repository catalog offers it, so starting it pulls first.
    pub pulled: bool,
    /// True when `avatar_src` came from an artifact card (local or catalog)
    /// rather than the derived `/avatars/<name>.svg` placeholder. A cached row
    /// then never gives up a real avatar to a catalog placeholder.
    pub avatar_from_card: bool,
    /// The env vars the agent's layers declare, from its card. The start form
    /// pre-fills the non-secret defaults and lists the rest by name. Empty for a
    /// catalog-only agent: its card is not on disk until it is pulled.
    pub secrets: Vec<CardSecret>,
}

/// `(name, tag, image, pulled_at, avatar_url, description, secrets_json)`.
type AgentRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Vec<CardSecret>,
);

/// The picker's rows: locally pulled agents unioned with the agents the
/// configured repositories publish. A pulled row wins on the same name (it is
/// what actually starts) and the catalog only fills in an avatar or a
/// description the local card lacked; a catalog-only name appears with the
/// catalog's own ref, so a repository can point an agent at another tag.
/// `pulled` is derived from "there is a row in `images`", never from the cache.
pub fn list_start_agent_options(
    data_dir: &Path,
    catalog_agents: &[RepoCatalogEntry],
) -> Vec<StartAgentOption> {
    let mut by_name: HashMap<String, StartAgentOption> = HashMap::new();
    for row in latest_pulled_agent_rows(read_pulled_agent_rows(data_dir)) {
        let option = option_from_row(row);
        by_name.insert(option.name.clone(), option);
    }
    for entry in catalog_agents {
        // The form starts sessions; a layer is not startable.
        if entry.kind != ImageKind::Agent || entry.name.is_empty() {
            continue;
        }
        match by_name.get_mut(&entry.name) {
            Some(existing) => fill_from_catalog(existing, entry),
            None => {
                by_name.insert(entry.name.clone(), option_from_catalog(entry));
            }
        }
    }
    let mut options: Vec<StartAgentOption> = by_name.into_values().collect();
    options.sort_by(|a, b| a.name.cmp(&b.name));
    options
}

fn read_pulled_agent_rows(data_dir: &Path) -> Vec<AgentRow> {
    let Ok(db) = open_rig_db(data_dir) else {
        return Vec::new();
    };
    let Ok(mut stmt) = db
        .prepare("SELECT name, tag, image, card_json, pulled_at FROM images WHERE kind = 'agent'")
    else {
        return Vec::new();
    };
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    });
    let Ok(rows) = rows else {
        return Vec::new();
    };
    let mut agents: Vec<AgentRow> = Vec::new();
    for row in rows.flatten() {
        let card: Option<serde_json::Value> = serde_json::from_str(&row.3).ok();
        let text = |key: &str| {
            card.as_ref()
                .and_then(|card| card.get(key))
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .filter(|value| !value.is_empty())
        };
        // The card's `secrets` carry name, required, description, default and
        // the secret flag. An older card without the new fields still parses
        // (they default), it just pre-fills nothing.
        let secrets: Vec<CardSecret> = card
            .as_ref()
            .and_then(|card| card.get("secrets"))
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        agents.push((
            row.0,
            row.1,
            row.2,
            row.4,
            text("avatarUrl"),
            text("description"),
            secrets,
        ));
    }
    agents
}

fn option_from_row(row: AgentRow) -> StartAgentOption {
    let (name, tag, image, _, avatar, description, secrets) = row;
    let avatar_src = agent_avatar_src(&name, &image, avatar.as_deref());
    StartAgentOption {
        avatar_src,
        // An avatar off the card's `avatarUrl` is the local truth; a derived
        // `/avatars/<name>.svg` is the placeholder a catalog may replace.
        avatar_from_card: avatar.is_some(),
        name,
        tag,
        image,
        description: description.unwrap_or_default(),
        pulled: true,
        secrets,
    }
}

fn option_from_catalog(entry: &RepoCatalogEntry) -> StartAgentOption {
    let image = catalog_image_ref(entry);
    let avatar_src = agent_avatar_src(
        &entry.name,
        &image,
        Some(entry.avatar_url.as_str()).filter(|url| !url.is_empty()),
    );
    StartAgentOption {
        avatar_src,
        avatar_from_card: !entry.avatar_url.is_empty(),
        name: entry.name.clone(),
        tag: entry.latest.clone(),
        image,
        description: entry.description.clone(),
        pulled: false,
        // The catalog entry carries no secrets; the card that has them lands on
        // disk only after a pull.
        secrets: Vec::new(),
    }
}

/// The pullable ref for a catalog entry, falling back to `name@latest` when the
/// entry carries no `image`.
fn catalog_image_ref(entry: &RepoCatalogEntry) -> String {
    if entry.image.is_empty() {
        format!("{}@{}", entry.name, entry.latest)
    } else {
        entry.image.clone()
    }
}

/// Fill a pulled row's gaps from its catalog row. The pulled row keeps its own
/// ref, tag and `pulled` verdict — it is what actually starts — and only takes
/// the catalog's avatar when its own card carried none.
fn fill_from_catalog(existing: &mut StartAgentOption, entry: &RepoCatalogEntry) {
    if !existing.avatar_from_card && !entry.avatar_url.is_empty() {
        existing.avatar_src = agent_avatar_src(
            &existing.name,
            &existing.image,
            Some(entry.avatar_url.as_str()),
        );
        existing.avatar_from_card = true;
    }
    if existing.description.is_empty() {
        existing.description = entry.description.clone();
    }
}

fn latest_pulled_agent_rows(agents: Vec<AgentRow>) -> Vec<AgentRow> {
    let mut by_name: HashMap<String, Vec<AgentRow>> = HashMap::new();
    for agent in agents {
        by_name.entry(agent.0.clone()).or_default().push(agent);
    }
    let mut picked: Vec<AgentRow> = by_name
        .into_values()
        .map(|versions| {
            if let Some(latest) = versions.iter().find(|v| v.1 == "latest") {
                return latest.clone();
            }
            versions
                .into_iter()
                .max_by(|a, b| a.3.cmp(&b.3))
                .expect("non-empty")
        })
        .collect();
    picked.sort_by(|a, b| a.0.cmp(&b.0));
    picked
}

pub fn agent_avatar_src(name: &str, _image: &str, avatar_url: Option<&str>) -> String {
    let spec = avatar_url.unwrap_or("").trim();
    if spec.starts_with("http://") || spec.starts_with("https://") || spec.starts_with('/') {
        return spec.to_string();
    }
    format!("/avatars/{}.svg", percent_encode(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Arc;

    use rig_core::core::card::ArtifactCard;
    use rig_core::core::error::RigError;
    use rig_core::registry::catalog::CatalogCache;
    use rig_core::registry::local_images::{open_rig_db, record_pulled_image, PulledImage};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn login_tickets_are_one_time() {
        let store = SessionTokenStore::default();
        let ticket = store.issue_login_ticket();
        assert!(store.redeem_login_ticket(&ticket));
        assert!(!store.redeem_login_ticket(&ticket));
        assert!(!store.redeem_login_ticket("nope"));
    }

    #[test]
    fn session_tokens_are_reusable_until_expiry() {
        let store = SessionTokenStore::default();
        let minted = store.mint_session_token("s1", vec!["acp".into()], 60_000);
        assert_eq!(minted.session.session_id, "s1");
        assert!(minted.session.has_scope("acp"));
        // Reusable: two validations succeed.
        assert_eq!(
            store
                .validate_session_token(&minted.token)
                .unwrap()
                .session_id,
            "s1"
        );
        assert_eq!(
            store
                .validate_session_token(&minted.token)
                .unwrap()
                .session_id,
            "s1"
        );
        assert!(store.validate_session_token("nope").is_none());
    }

    #[test]
    fn expired_session_tokens_are_rejected() {
        let store = SessionTokenStore::default();
        let minted = store.mint_session_token("s1", vec!["acp".into()], -1);
        assert!(store.validate_session_token(&minted.token).is_none());
    }

    #[test]
    fn login_tickets_are_not_session_tokens() {
        let store = SessionTokenStore::default();
        let ticket = store.issue_login_ticket();
        assert!(store.validate_session_token(&ticket).is_none());
        assert!(store.revoke_session("s1") == 0);
    }

    #[test]
    fn revoke_session_drops_only_that_sessions_tokens() {
        let store = SessionTokenStore::default();
        let a = store.mint_session_token("a", vec!["acp".into()], 60_000);
        let a2 = store.mint_session_token("a", vec!["acp".into()], 60_000);
        let b = store.mint_session_token("b", vec!["acp".into()], 60_000);
        assert_eq!(store.revoke_session("a"), 2);
        assert!(store.validate_session_token(&a.token).is_none());
        assert!(store.validate_session_token(&a2.token).is_none());
        assert!(store.validate_session_token(&b.token).is_some());
    }

    #[test]
    fn retain_sessions_prunes_ended_sessions() {
        let store = SessionTokenStore::default();
        let a = store.mint_session_token("a", vec!["acp".into()], 60_000);
        let b = store.mint_session_token("b", vec!["acp".into()], 60_000);
        assert_eq!(store.retain_sessions(|id| id == "a"), 1);
        assert!(store.validate_session_token(&a.token).is_some());
        assert!(store.validate_session_token(&b.token).is_none());
    }

    #[test]
    fn cookie_round_trips() {
        let header = token_cookie_header("a b", false);
        assert!(header.contains("Max-Age=31536000"));
        assert_eq!(
            read_cookie(Some(&format!("x=1; {header}")), TOKEN_COOKIE),
            Some("a b".into())
        );
        let cleared = token_cookie_header("", false);
        assert!(cleared.contains("Max-Age=0"));
    }

    #[test]
    fn formats_sizes_and_uptime() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2.0 KiB");
        let created = chrono::DateTime::parse_from_rfc3339("2026-10-03T00:00:00Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(
            format_uptime("2026-10-03T00:00:00Z", created + 90_000),
            "1m"
        );
    }

    #[test]
    fn svg_avatar_is_deterministic() {
        assert_eq!(svg_avatar("deepwriter"), svg_avatar("deepwriter"));
        assert_ne!(svg_avatar("a"), svg_avatar("b"));
    }

    // --- picker rows: local `images` union repository catalogs ---

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("rig-runtime-core-web-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Record a pulled agent the way `resolve_image_outputs` does, with the
    /// card fields the picker reads back.
    fn record_agent(
        dir: &Path,
        name: &str,
        tag: &str,
        pulled_at: &str,
        avatar_url: &str,
        description: &str,
    ) {
        let repo = "https://repo.slopkit.dev";
        let image = format!("{repo}/agents/{name}@{tag}");
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: name.to_string(),
            tag: tag.to_string(),
            repo: repo.to_string(),
            image: image.clone(),
            avatar_url: avatar_url.to_string(),
            description: description.to_string(),
            ..Default::default()
        };
        let mut db = open_rig_db(dir).expect("open rig db");
        record_pulled_image(
            &mut db,
            &PulledImage {
                image,
                card,
                store_path: Some("/nix/store/root".to_string()),
                materialize_store_path: None,
            },
        )
        .expect("record pulled image");
        // `record_pulled_image` stamps its own `pulled_at`; the tag/dedupe rule
        // only needs the ordering, so nudge the row when a caller pins one.
        db.execute(
            "UPDATE images SET pulled_at = ?1 WHERE name = ?2 AND tag = ?3",
            rusqlite::params![pulled_at, name, tag],
        )
        .expect("set pulled_at");
    }

    fn catalog_entry(
        kind: ImageKind,
        name: &str,
        tag: &str,
        avatar: &str,
        text: &str,
    ) -> RepoCatalogEntry {
        RepoCatalogEntry {
            kind,
            name: name.to_string(),
            latest: tag.to_string(),
            description: text.to_string(),
            image: format!("https://repo.slopkit.dev/agents/{name}@{tag}"),
            avatar_url: avatar.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn catalog_only_agent_is_one_row_marked_not_pulled() {
        let dir = TempDir::new("catalog-only");
        let options = list_start_agent_options(
            dir.path(),
            &[catalog_entry(
                ImageKind::Agent,
                "operator",
                "latest",
                "https://repo.slopkit.dev/agents/operator@latest/avatar.png",
                "the operator agent",
            )],
        );
        assert_eq!(options.len(), 1);
        let row = &options[0];
        assert_eq!(row.name, "operator");
        assert_eq!(row.tag, "latest");
        assert_eq!(row.image, "https://repo.slopkit.dev/agents/operator@latest");
        assert!(!row.pulled);
        assert_eq!(row.description, "the operator agent");
        assert_eq!(
            row.avatar_src,
            "https://repo.slopkit.dev/agents/operator@latest/avatar.png"
        );
    }

    #[test]
    fn a_pulled_row_wins_but_the_catalog_fills_its_avatar() {
        let dir = TempDir::new("pulled-wins");
        record_agent(
            dir.path(),
            "deepwriter",
            "latest",
            "2026-01-01T00:00:00Z",
            "",
            "",
        );
        let options = list_start_agent_options(
            dir.path(),
            &[catalog_entry(
                ImageKind::Agent,
                "deepwriter",
                "latest",
                "https://repo.slopkit.dev/agents/deepwriter@latest/avatar.png",
                "writes deeply",
            )],
        );
        assert_eq!(options.len(), 1);
        let row = &options[0];
        // The DB ref is what actually starts; the catalog only fills gaps.
        assert_eq!(
            row.image,
            "https://repo.slopkit.dev/agents/deepwriter@latest"
        );
        assert_eq!(row.description, "writes deeply");
        assert!(row.pulled, "a local row is still what starts");
    }

    #[test]
    fn a_pulled_row_with_its_own_avatar_stays_pulled() {
        let dir = TempDir::new("pulled-avatar");
        record_agent(
            dir.path(),
            "deepwriter",
            "latest",
            "2026-01-01T00:00:00Z",
            "https://cdn.example/deepwriter.png",
            "local description",
        );
        let options = list_start_agent_options(
            dir.path(),
            &[catalog_entry(
                ImageKind::Agent,
                "deepwriter",
                "latest",
                "https://repo.slopkit.dev/agents/deepwriter@latest/avatar.png",
                "catalog description",
            )],
        );
        assert_eq!(options.len(), 1);
        assert!(options[0].pulled);
        assert_eq!(options[0].avatar_src, "https://cdn.example/deepwriter.png");
        assert_eq!(options[0].description, "local description");
    }

    #[test]
    fn a_relative_card_avatar_is_not_replaced_by_a_catalog_one() {
        let dir = TempDir::new("relative-avatar");
        record_agent(
            dir.path(),
            "deepwriter",
            "latest",
            "2026-01-01T00:00:00Z",
            "/avatars/deepwriter.svg",
            "",
        );
        let options = list_start_agent_options(
            dir.path(),
            &[catalog_entry(
                ImageKind::Agent,
                "deepwriter",
                "latest",
                "https://repo.slopkit.dev/agents/deepwriter@latest/avatar.png",
                "",
            )],
        );
        assert_eq!(options.len(), 1);
        // The card named this avatar, so the catalog's is not an upgrade.
        assert_eq!(options[0].avatar_src, "/avatars/deepwriter.svg");
        assert!(options[0].avatar_from_card);
    }

    #[test]
    fn a_catalog_row_keeps_its_own_avatar() {
        let dir = TempDir::new("catalog-avatar");
        let options = list_start_agent_options(
            dir.path(),
            &[catalog_entry(
                ImageKind::Agent,
                "operator",
                "latest",
                "https://repo.slopkit.dev/agents/operator@latest/avatar.png",
                "",
            )],
        );
        assert_eq!(
            options[0].avatar_src,
            "https://repo.slopkit.dev/agents/operator@latest/avatar.png"
        );
        assert!(options[0].avatar_from_card);
    }

    #[test]
    fn a_row_without_any_avatar_falls_back_to_the_generated_one() {
        let dir = TempDir::new("no-avatar");
        let options = list_start_agent_options(
            dir.path(),
            &[catalog_entry(
                ImageKind::Agent,
                "operator",
                "latest",
                "",
                "",
            )],
        );
        assert_eq!(options[0].avatar_src, "/avatars/operator.svg");
        assert!(!options[0].avatar_from_card);
    }

    #[test]
    fn one_row_per_name_across_repos_and_the_db() {
        let dir = TempDir::new("dedupe");
        record_agent(
            dir.path(),
            "deepwriter",
            "latest",
            "2026-01-01T00:00:00Z",
            "",
            "",
        );
        let entry = catalog_entry(ImageKind::Agent, "deepwriter", "latest", "", "");
        let options = list_start_agent_options(dir.path(), &[entry.clone(), entry]);
        assert_eq!(options.len(), 1);
    }

    #[test]
    fn layer_entries_never_become_picker_rows() {
        let dir = TempDir::new("layers");
        let options = list_start_agent_options(
            dir.path(),
            &[
                catalog_entry(ImageKind::Layer, "base", "latest", "", ""),
                catalog_entry(ImageKind::Agent, "operator", "latest", "", ""),
            ],
        );
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].name, "operator");
    }

    #[test]
    fn the_latest_tag_beats_the_newest_pulled_at() {
        let dir = TempDir::new("latest-tag");
        record_agent(
            dir.path(),
            "deepwriter",
            "v1",
            "2026-09-01T00:00:00Z",
            "",
            "",
        );
        record_agent(
            dir.path(),
            "deepwriter",
            "latest",
            "2026-01-01T00:00:00Z",
            "",
            "",
        );
        let options = list_start_agent_options(dir.path(), &[]);
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].tag, "latest");
    }

    #[test]
    fn without_a_latest_tag_the_newest_pulled_at_wins() {
        let dir = TempDir::new("newest-pulled");
        record_agent(
            dir.path(),
            "deepwriter",
            "v1",
            "2026-09-01T00:00:00Z",
            "",
            "",
        );
        record_agent(
            dir.path(),
            "deepwriter",
            "v2",
            "2026-01-01T00:00:00Z",
            "",
            "",
        );
        let options = list_start_agent_options(dir.path(), &[]);
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].tag, "v1");
        assert!(options[0].pulled);
    }

    #[test]
    fn rows_are_sorted_by_name() {
        let dir = TempDir::new("sorted");
        record_agent(
            dir.path(),
            "zebra",
            "latest",
            "2026-01-01T00:00:00Z",
            "",
            "",
        );
        let options = list_start_agent_options(
            dir.path(),
            &[catalog_entry(
                ImageKind::Agent,
                "aardvark",
                "latest",
                "",
                "",
            )],
        );
        let names: Vec<&str> = options.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, vec!["aardvark", "zebra"]);
    }

    #[test]
    fn a_repo_with_nothing_pulled_returns_only_catalog_rows() {
        let dir = TempDir::new("empty-db");
        let options = list_start_agent_options(
            dir.path(),
            &[
                catalog_entry(ImageKind::Agent, "operator", "latest", "", ""),
                catalog_entry(ImageKind::Agent, "deepwriter", "latest", "", ""),
            ],
        );
        assert_eq!(options.len(), 2);
        assert!(options.iter().all(|row| !row.pulled));
    }

    #[test]
    fn a_catalog_without_entries_leaves_the_local_list_alone() {
        let dir = TempDir::new("no-catalog");
        record_agent(
            dir.path(),
            "deepwriter",
            "latest",
            "2026-01-01T00:00:00Z",
            "",
            "",
        );
        let options = list_start_agent_options(dir.path(), &[]);
        assert_eq!(options.len(), 1);
        assert!(options[0].pulled);
    }

    #[test]
    fn a_missing_data_dir_is_an_empty_picker_not_a_panic() {
        let dir = std::env::temp_dir().join(format!(
            "rig-runtime-core-web-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let options = list_start_agent_options(
            &dir,
            &[catalog_entry(
                ImageKind::Agent,
                "operator",
                "latest",
                "",
                "",
            )],
        );
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].name, "operator");
    }

    /// One HTTP server on a std thread answering every request with `body` and
    /// `status`, counting what it served.
    fn stub_server(status: &'static str, body: &'static str) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
        let port = listener.local_addr().expect("stub address").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut socket) = stream else { return };
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request);
                counter.fetch_add(1, Ordering::SeqCst);
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.flush();
            }
        });
        (format!("http://127.0.0.1:{port}"), hits)
    }

    /// The picker row set the homepage would build for a repository.
    fn picker_rows(cache: &CatalogCache, repos: &[String]) -> Vec<StartAgentOption> {
        let agents = cache.refresh(repos, |_: &str, _: &RigError| {});
        let dir = TempDir::new("picker-rows");
        list_start_agent_options(dir.path(), &agents)
    }

    #[test]
    fn an_unreachable_repository_leaves_the_local_list_and_logs_once() {
        let (url, hits) = stub_server("500 Internal Server Error", "boom");
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![url];
        let dir = TempDir::new("fallback");
        let mut lines: Vec<String> = Vec::new();
        for _ in 0..3 {
            let agents = cache.refresh(&repos, |repo, err: &RigError| {
                lines.push(format!("catalog fetch failed for {repo}: {}", err.message));
            });
            assert!(list_start_agent_options(dir.path(), &agents).is_empty());
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1, "one attempt per TTL window");
        assert_eq!(lines.len(), 1, "one log line per TTL window");
        assert!(lines[0].starts_with("catalog fetch failed for http://127.0.0.1:"));
        assert!(lines[0].contains("500"));
    }

    #[test]
    fn a_reachable_repository_lists_its_agents_alongside_the_pulled_ones() {
        let body = r#"{"repo":"https://repo.test","agents":[{"kind":"agent","name":"operator","latest":"latest","description":"d","image":"https://repo.test/agents/operator@latest","avatarUrl":""}],"layers":[]}"#;
        let (url, hits) = stub_server("200 OK", body);
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![url];
        let rows = picker_rows(&cache, &repos);
        // A second load inside the window costs no request.
        let again = picker_rows(&cache, &repos);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "operator");
        assert_eq!(again.len(), 1);
        assert!(!rows[0].pulled);
    }

    #[test]
    fn a_404_repository_is_not_an_error() {
        let (url, _hits) = stub_server("404 Not Found", "nope");
        let cache = CatalogCache::new(Duration::from_secs(300));
        let repos = vec![url];
        let mut lines: Vec<String> = Vec::new();
        let rows = cache.refresh(&repos, |repo, err| {
            lines.push(format!("catalog fetch failed for {repo}: {}", err.message));
        });
        assert!(rows.is_empty());
        assert!(lines.is_empty(), "a 404 is an empty catalog, not a failure");
    }
}

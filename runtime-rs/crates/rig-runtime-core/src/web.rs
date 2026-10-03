//! Web helpers for the hosted UI: login tickets, token cookie, sizes, uptime,
//! start-agent options, avatars, and per-session memory.
//!
//! Ported from `runtime/src/web/*.ts` and `rig/src/lib/avatar.ts`.

use std::collections::HashMap;
use std::path::Path;

use rig_core::registry::local_images::open_rig_db;

pub const TOKEN_COOKIE: &str = "rig-runtime-token";

/// One-time tickets that the CLI prints on session links.
pub struct LoginTicketStore {
    tickets: std::sync::Mutex<HashMap<String, i64>>,
    ttl_ms: i64,
}

impl LoginTicketStore {
    pub fn new(ttl_ms: i64) -> Self {
        Self {
            tickets: std::sync::Mutex::new(HashMap::new()),
            ttl_ms,
        }
    }

    pub fn issue(&self) -> String {
        let token = random_base64url(32);
        let expires = now_ms() + self.ttl_ms;
        self.tickets
            .lock()
            .expect("login tickets")
            .insert(token.clone(), expires);
        token
    }

    pub fn redeem(&self, token: &str) -> bool {
        let expires = self.tickets.lock().expect("login tickets").remove(token);
        match expires {
            Some(expires) => now_ms() < expires,
            None => false,
        }
    }
}

impl Default for LoginTicketStore {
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

fn random_base64url(len: usize) -> String {
    let bytes: Vec<u8> = (0..len)
        .map(|_| {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            let mix = nanos
                .wrapping_mul(6364136223846793005)
                .wrapping_add(std::process::id() as u64);
            (mix >> 33) as u8
        })
        .collect();
    base64url(&bytes)
}

fn base64url(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        }
    }
    out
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
}

/// Pulled agents from the shared `images` table, latest first.
pub fn list_start_agents(data_dir: &Path) -> Vec<StartAgentOption> {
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
        let avatar = serde_json::from_str::<serde_json::Value>(&row.3)
            .ok()
            .and_then(|card| {
                card.get("avatarUrl")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            });
        agents.push((row.0, row.1, row.2, row.4, avatar));
    }
    latest_pulled_agent_options(agents)
}

/// `(name, tag, image, pulled_at, avatar_url)`.
type AgentRow = (String, String, String, String, Option<String>);

fn latest_pulled_agent_options(agents: Vec<AgentRow>) -> Vec<StartAgentOption> {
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
        .into_iter()
        .map(|(name, tag, image, _, avatar)| StartAgentOption {
            avatar_src: agent_avatar_src(&name, &image, avatar.as_deref()),
            name,
            tag,
            image,
        })
        .collect()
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

    #[test]
    fn login_tickets_are_one_time() {
        let store = LoginTicketStore::default();
        let ticket = store.issue();
        assert!(store.redeem(&ticket));
        assert!(!store.redeem(&ticket));
        assert!(!store.redeem("nope"));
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
}

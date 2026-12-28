//! Web helpers for the hosted UI: the token cookie, sizes, uptime, start-agent
//! options, and per-session memory.
//!
//! Credentials themselves live in [`crate::tokens`]; the generated avatar mark
//! lives in [`rig_core::core::avatar`].
//!
//! Ported from `runtime/src/web/*.ts`.

use std::collections::HashMap;
use std::path::Path;

use rig_core::core::card::{CardSecret, RepoCatalogEntry};
use rig_core::core::image_ref::ImageKind;
use rig_core::core::time::now_millis;
use rig_core::core::url::percent_decode;
use rig_core::registry::local_images::{list_pulled_agent_versions, PulledAgentVersion};

use crate::home_mounts::mounted_homes;

pub const TOKEN_COOKIE: &str = "rig-runtime-token";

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
            rig_core::core::url::encode_cookie_value(token),
            flags.join("; ")
        )
    }
}

/// Apparent file size of a tree. Skips symlinks so nix store links are not followed.
pub fn directory_size_bytes(dir: &Path) -> Option<u64> {
    // A path that is not there has no size; what it is does not matter.
    std::fs::symlink_metadata(dir).ok()?;
    let mut total = 0u64;
    walk_size(dir, &mut total);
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
    let Some(created) = crate::lifecycle::parse_time(created_at) else {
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
    format_uptime(created_at, now_millis())
}

/// Resident memory of every session with processes, keyed by its home's
/// [`home_tail`](crate::home_mounts::home_tail): the summed VmRSS of the
/// processes that have that home at `/home/agent`, in one scan of `proc_root`.
pub fn sessions_rss_bytes(proc_root: &Path) -> HashMap<String, u64> {
    let mut by_home = HashMap::new();
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return by_home;
    };
    for entry in entries.flatten() {
        let pid = entry.file_name();
        let pid = pid.to_string_lossy();
        if !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(mountinfo) = std::fs::read_to_string(entry.path().join("mountinfo")) else {
            continue;
        };
        let homes = mounted_homes(&mountinfo);
        if homes.is_empty() {
            continue;
        }
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            continue;
        };
        let Some(rss) = parse_vm_rss(&status) else {
            continue;
        };
        for home in homes {
            *by_home.entry(home).or_default() += rss;
        }
    }
    by_home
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
    for row in latest_pulled_agent_rows(list_pulled_agent_versions(data_dir)) {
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

fn option_from_row(row: PulledAgentVersion) -> StartAgentOption {
    let avatar_src = agent_avatar_src(&row.name, row.avatar_url.as_deref());
    StartAgentOption {
        avatar_src,
        // An avatar off the card's `avatarUrl` is the local truth; a derived
        // `/avatars/<name>.svg` is the placeholder a catalog may replace.
        avatar_from_card: row.avatar_url.is_some(),
        name: row.name,
        tag: row.tag,
        image: row.image,
        description: row.description.unwrap_or_default(),
        pulled: true,
        secrets: row.secrets,
    }
}

fn option_from_catalog(entry: &RepoCatalogEntry) -> StartAgentOption {
    let image = catalog_image_ref(entry);
    let avatar_src = agent_avatar_src(
        &entry.name,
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

/// The pullable ref for a catalog entry, falling back to `name:latest` when the
/// entry carries no `image`.
fn catalog_image_ref(entry: &RepoCatalogEntry) -> String {
    if entry.image.is_empty() {
        format!("{}:{}", entry.name, entry.latest)
    } else {
        entry.image.clone()
    }
}

/// Fill a pulled row's gaps from its catalog row. The pulled row keeps its own
/// ref, tag and `pulled` verdict — it is what actually starts — and only takes
/// the catalog's avatar when its own card carried none.
fn fill_from_catalog(existing: &mut StartAgentOption, entry: &RepoCatalogEntry) {
    if !existing.avatar_from_card && !entry.avatar_url.is_empty() {
        existing.avatar_src = agent_avatar_src(&existing.name, Some(entry.avatar_url.as_str()));
        existing.avatar_from_card = true;
    }
    if existing.description.is_empty() {
        existing.description = entry.description.clone();
    }
}

fn latest_pulled_agent_rows(agents: Vec<PulledAgentVersion>) -> Vec<PulledAgentVersion> {
    let mut by_name: HashMap<String, Vec<PulledAgentVersion>> = HashMap::new();
    for agent in agents {
        by_name.entry(agent.name.clone()).or_default().push(agent);
    }
    let mut picked: Vec<PulledAgentVersion> = by_name
        .into_values()
        .map(|versions| {
            if let Some(latest) = versions.iter().find(|v| v.tag == "latest") {
                return latest.clone();
            }
            versions
                .into_iter()
                .max_by(|a, b| a.pulled_at.cmp(&b.pulled_at))
                .expect("non-empty")
        })
        .collect();
    picked.sort_by(|a, b| a.name.cmp(&b.name));
    picked
}

/// The avatar a start-form row or a card shows: the supplied URL when it is
/// absolute or rooted, else the generated mark for `name`.
pub fn agent_avatar_src(name: &str, avatar_url: Option<&str>) -> String {
    let spec = avatar_url.unwrap_or("").trim();
    if spec.starts_with("http://") || spec.starts_with("https://") || spec.starts_with('/') {
        return spec.to_string();
    }
    rig_core::core::avatar::avatar_path(name)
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
    fn reads_cookie_escapes_as_utf8() {
        let header = |value: &str| format!("x=1; {TOKEN_COOKIE}={value}");
        assert_eq!(
            read_cookie(Some(&header("caf%C3%A9")), TOKEN_COOKIE),
            Some("café".into())
        );
        // A `+` is a literal `+` in a cookie, not a space.
        assert_eq!(
            read_cookie(Some(&header("a+b")), TOKEN_COOKIE),
            Some("a+b".into())
        );
        // Malformed escapes are left as written instead of slicing a `&str`
        // mid-character, which is what killed the request before any
        // credential check.
        assert_eq!(
            read_cookie(Some(&header("%aé")), TOKEN_COOKIE),
            Some("%aé".into())
        );
        assert_eq!(
            read_cookie(Some(&header("%zz")), TOKEN_COOKIE),
            Some("%zz".into())
        );
        assert_eq!(
            read_cookie(Some(&header("100%")), TOKEN_COOKIE),
            Some("100%".into())
        );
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

    // --- session memory: a fake `/proc` ---

    fn process(proc: &Path, pid: &str, mounts: &[&str], rss_kb: u64) {
        let dir = proc.join(pid);
        std::fs::create_dir_all(&dir).unwrap();
        let mut table = "1958 1957 0:97 / /home rw,nosuid - tmpfs tmpfs rw\n".to_string();
        for mount in mounts {
            table.push_str(&format!(
                "1959 1958 0:38 {mount} rw,noatime master:1 - btrfs /dev/dm-0 rw\n"
            ));
        }
        std::fs::write(dir.join("mountinfo"), table).unwrap();
        std::fs::write(
            dir.join("status"),
            format!("Name:\tnode\nVmHWM:\t  999999 kB\nVmRSS:\t  {rss_kb} kB\n"),
        )
        .unwrap();
    }

    fn memory(proc: &Path, id: &str) -> Option<u64> {
        sessions_rss_bytes(proc)
            .get(&format!("/sessions/{id}/home"))
            .copied()
    }

    #[test]
    fn session_memory_matches_a_mount_root_with_a_filesystem_prefix() {
        let proc = TempDir::new("rss-prefix");
        process(
            proc.path(),
            "10",
            &["/@/data/sessions/aaaa/home /home/agent"],
            10,
        );
        process(
            proc.path(),
            "11",
            &["/k3s/storage/pvc-1_rig_data/sessions/bbbb/home /home/agent"],
            20,
        );
        process(
            proc.path(),
            "12",
            &["/my\\040data/sessions/cccc/home /home/agent"],
            30,
        );
        assert_eq!(memory(proc.path(), "aaaa"), Some(10 * 1024));
        assert_eq!(memory(proc.path(), "bbbb"), Some(20 * 1024));
        assert_eq!(memory(proc.path(), "cccc"), Some(30 * 1024));
    }

    #[test]
    fn session_memory_sums_its_processes() {
        let proc = TempDir::new("rss-sum");
        process(
            proc.path(),
            "10",
            &["/data/sessions/aaaa/home /home/agent"],
            10,
        );
        process(
            proc.path(),
            "11",
            &["/data/sessions/aaaa/home /home/agent"],
            5,
        );
        process(
            proc.path(),
            "12",
            &["/data/sessions/bbbb/home /home/agent"],
            7,
        );
        assert_eq!(memory(proc.path(), "aaaa"), Some(15 * 1024));
        assert_eq!(memory(proc.path(), "bbbb"), Some(7 * 1024));
    }

    #[test]
    fn session_memory_counts_a_process_once_for_a_home_on_two_mount_lines() {
        let proc = TempDir::new("rss-twice");
        let home = "/data/sessions/aaaa/home /home/agent";
        process(proc.path(), "10", &[home, home], 10);
        assert_eq!(memory(proc.path(), "aaaa"), Some(10 * 1024));
    }

    #[test]
    fn session_memory_ignores_processes_of_no_session() {
        let proc = TempDir::new("rss-none");
        process(
            proc.path(),
            "10",
            &["/@/home /home", "/agent /home/agent"],
            10,
        );
        process(
            proc.path(),
            "self",
            &["/data/sessions/aaaa/home /home/agent"],
            10,
        );
        assert!(sessions_rss_bytes(proc.path()).is_empty());
    }

    #[test]
    fn session_memory_skips_a_process_that_went_away() {
        let proc = TempDir::new("rss-gone");
        let home = "/data/sessions/aaaa/home /home/agent";
        process(proc.path(), "10", &[home], 10);
        std::fs::remove_file(proc.path().join("10/status")).unwrap();
        process(proc.path(), "11", &[home], 10);
        std::fs::remove_file(proc.path().join("11/mountinfo")).unwrap();
        std::fs::create_dir_all(proc.path().join("12")).unwrap();
        process(proc.path(), "13", &[home], 5);
        assert_eq!(memory(proc.path(), "aaaa"), Some(5 * 1024));
    }

    #[test]
    fn session_memory_ignores_a_workdir_mapped_from_another_sessions_home() {
        let proc = TempDir::new("rss-mapped");
        process(
            proc.path(),
            "10",
            &[
                "/data/sessions/bbbb/home /home/agent",
                "/data/sessions/aaaa/home /workspace",
                "/data/sessions/aaaa/home/project /home/agent/project",
            ],
            10,
        );
        assert_eq!(memory(proc.path(), "aaaa"), None);
        assert_eq!(memory(proc.path(), "bbbb"), Some(10 * 1024));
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
        let image = format!("{repo}/agents/{name}/tags/{tag}");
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
            image: format!("https://repo.slopkit.dev/agents/{name}/tags/{tag}"),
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
                "https://repo.slopkit.dev/agents/operator/tags/latest/avatar.png",
                "the operator agent",
            )],
        );
        assert_eq!(options.len(), 1);
        let row = &options[0];
        assert_eq!(row.name, "operator");
        assert_eq!(row.tag, "latest");
        assert_eq!(
            row.image,
            "https://repo.slopkit.dev/agents/operator/tags/latest"
        );
        assert!(!row.pulled);
        assert_eq!(row.description, "the operator agent");
        assert_eq!(
            row.avatar_src,
            "https://repo.slopkit.dev/agents/operator/tags/latest/avatar.png"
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
                "https://repo.slopkit.dev/agents/deepwriter/tags/latest/avatar.png",
                "writes deeply",
            )],
        );
        assert_eq!(options.len(), 1);
        let row = &options[0];
        // The DB ref is what actually starts; the catalog only fills gaps.
        assert_eq!(
            row.image,
            "https://repo.slopkit.dev/agents/deepwriter/tags/latest"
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
                "https://repo.slopkit.dev/agents/deepwriter/tags/latest/avatar.png",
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
                "https://repo.slopkit.dev/agents/deepwriter/tags/latest/avatar.png",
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
                "https://repo.slopkit.dev/agents/operator/tags/latest/avatar.png",
                "",
            )],
        );
        assert_eq!(
            options[0].avatar_src,
            "https://repo.slopkit.dev/agents/operator/tags/latest/avatar.png"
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
        let body = r#"{"repo":"https://repo.test","agents":[{"kind":"agent","name":"operator","latest":"latest","description":"d","image":"https://repo.test/agents/operator/tags/latest","avatarUrl":""}],"layers":[]}"#;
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

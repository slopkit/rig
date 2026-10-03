//! Sanitizers that reduce commands, refs, and errors to safe categorical data.
//!
//! Ports `analytics-sanitize.ts`. No path, argv element, token, URL, or session
//! name may survive these functions.

use std::sync::OnceLock;

use regex::Regex;

use super::event::{AnalyticsErrorCategory, ANALYTICS_COMMAND_PATHS};

/// Provider/agent segment: letters, digits, dot, underscore, dash.
fn safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Return only the known command path at the beginning of argv. Arguments are
/// intentionally ignored, not redacted in place.
pub fn sanitize_command(args: &[String]) -> String {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut best = "";
    let mut best_len = 0usize;
    for &path in ANALYTICS_COMMAND_PATHS {
        let path_words: Vec<&str> = path.split(' ').collect();
        if path_words.len() <= best_len {
            continue;
        }
        if path_words
            .iter()
            .enumerate()
            .all(|(index, word)| words.get(index).copied() == Some(*word))
        {
            best = path;
            best_len = path_words.len();
        }
    }
    best.to_string()
}

fn parse_safe_name_tag(value: &str) -> Option<(String, String)> {
    let at = value.rfind('@');
    let (mut name, mut tag) = match at {
        Some(at) if at > 0 => {
            let tag = &value[at + 1..];
            (
                value[..at].to_string(),
                if tag.is_empty() {
                    "latest".to_string()
                } else {
                    tag.to_string()
                },
            )
        }
        _ => (value.to_string(), "latest".to_string()),
    };

    if let Some(slash) = name.rfind('/') {
        name = name[slash + 1..].to_string();
    }

    // Published image URLs also use the conventional host/name:tag form.
    if at.is_none() {
        if let Some(colon) = name.rfind(':') {
            if colon > 0 {
                tag = name[colon + 1..].to_string();
                name = name[..colon].to_string();
            }
        }
    }

    if safe_segment(&name) && safe_segment(&tag) {
        Some((name, tag))
    } else {
        None
    }
}

pub fn sanitize_agent_ref(reference: &str) -> Option<(String, String)> {
    if reference.is_empty()
        || reference.chars().any(char::is_whitespace)
        || reference.starts_with('/')
        || reference.contains('\\')
    {
        return None;
    }

    let lower = reference.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("s3://") {
        let url = url::Url::parse(reference).ok()?;
        let leaf = url.path().split('/').rfind(|s| !s.is_empty())?;
        return parse_safe_name_tag(leaf);
    }

    match crate::registry::pull::parse_layer_ref(reference) {
        Ok(parsed) => {
            if safe_segment(&parsed.name) && safe_segment(&parsed.tag) {
                Some((parsed.name, parsed.tag))
            } else {
                None
            }
        }
        Err(_) => parse_safe_name_tag(reference),
    }
}

/// Classify a runtime without retaining its host, path, query, or token.
pub fn sanitize_runtime_url(url: Option<&str>) -> Option<&'static str> {
    let url = url?;
    if url.trim().is_empty() {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    Some(if crate::runtime::endpoint::is_local_url(parsed.as_str()) {
        "local"
    } else {
        "remote"
    })
}

pub fn sanitize_runtime_location(value: Option<&str>) -> &'static str {
    match value {
        Some("local") => "local",
        Some("remote") => "remote",
        Some("hosted") => "hosted",
        _ => "unknown",
    }
}

pub fn sanitize_backend(value: Option<&str>) -> &'static str {
    match value {
        Some("nix") => "nix",
        Some("firecracker") => "firecracker",
        _ => "unknown",
    }
}

pub fn sanitize_session_status(value: Option<&str>) -> &'static str {
    match value {
        Some("creating") => "creating",
        Some("running") => "running",
        Some("idle") => "idle",
        Some("suspended") => "suspended",
        Some("stopped") => "stopped",
        Some("failed") => "failed",
        _ => "unknown",
    }
}

fn safe_version_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")
            .expect("version regex")
    })
}

pub fn sanitize_version(value: Option<&str>) -> String {
    let Some(value) = value else {
        return "unknown".to_string();
    };
    if value == "dev" || value == "unknown" {
        return value.to_string();
    }
    if value.len() <= 64 && safe_version_re().is_match(value) {
        value.to_string()
    } else {
        "unknown".to_string()
    }
}

/// Provider or kind id: safe token only, never a URL or free-form payload.
pub fn sanitize_trigger_token(value: Option<&str>) -> String {
    match value {
        Some(v) if v.len() <= 64 && safe_segment(v) => v.to_string(),
        _ => "unknown".to_string(),
    }
}

/// Minimal shape of a JS-style error: `name`, `code`, `status`.
#[derive(Debug, Clone, Default)]
pub struct ErrorInfo {
    pub name: Option<String>,
    pub code: Option<String>,
    pub status: Option<u16>,
}

pub fn error_category(error: Option<&ErrorInfo>) -> AnalyticsErrorCategory {
    use AnalyticsErrorCategory::*;
    let Some(error) = error else {
        return Unknown;
    };
    let name = error.name.as_deref().unwrap_or("").to_ascii_lowercase();
    let code = error.code.as_deref().unwrap_or("").to_ascii_lowercase();
    let status = error.status.unwrap_or(0);

    if name == "aborterror" || name.contains("timeout") || code.contains("timeout") {
        return Timeout;
    }
    if status == 401 || status == 403 || name.contains("permission") {
        return PermissionDenied;
    }
    if status == 404 || name.contains("notfound") || code == "enoent" {
        return NotFound;
    }
    if name.contains("network") || code.contains("econn") || code.contains("network") {
        return Network;
    }
    if name.contains("input") || name.contains("usage") || code == "einval" {
        return InvalidInput;
    }
    if name.contains("error") {
        return Internal;
    }
    Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn sanitize_command_keeps_only_the_known_path() {
        assert_eq!(sanitize_command(&args(&["pull", "--x"])), "pull");
        assert_eq!(sanitize_command(&args(&["pull"])), "pull");
        assert_eq!(
            sanitize_command(&args(&["config", "analytics", "on", "--verbose"])),
            "config analytics"
        );
        assert_eq!(
            sanitize_command(&args(&["session", "create", "--agent", "x"])),
            "session create"
        );
        assert_eq!(
            sanitize_command(&args(&["runtime", "start", "--port", "7443"])),
            "runtime start"
        );
        assert_eq!(sanitize_command(&args(&["not-a-command", "pull"])), "");
        assert_eq!(sanitize_command(&[]), "");
    }

    #[test]
    fn sanitize_command_covers_every_noun_first_path() {
        let paths: &[&[&str]] = &[
            &["workspace", "new"],
            &["layer", "new"],
            &["layer", "list"],
            &["layer", "add"],
            &["layer", "remove"],
            &["agent", "new"],
            &["agent", "list"],
            &["agent", "build"],
            &["agent", "remove"],
            &["session", "create"],
            &["session", "list"],
            &["session", "get"],
            &["session", "suspend"],
            &["session", "resume"],
            &["runtime", "start"],
            &["runtime", "restart"],
            &["runtime", "stop"],
            &["runtime", "status"],
            &["runtime", "login"],
            &["runtime", "switch"],
            &["runtime", "list"],
            &["repo", "remove"],
            &["card", "serve"],
            &["secrets", "check"],
            &["config", "analytics"],
            &["completion"],
            &["inspect"],
            &["pull"],
            &["publish"],
            &["attach"],
            &["shell"],
            &["nuke"],
            &["update"],
            &["version"],
            &["help"],
        ];
        for words in paths {
            let sanitized = sanitize_command(&args(words));
            assert!(
                !sanitized.is_empty(),
                "no known path for {words:?}: sanitized to \"\""
            );
            assert!(
                ANALYTICS_COMMAND_PATHS.contains(&sanitized.as_str()),
                "{words:?} sanitized to unknown path {sanitized:?}"
            );
            assert_eq!(
                sanitized,
                words.join(" "),
                "{words:?} did not sanitize to itself"
            );
        }
    }

    #[test]
    fn sanitize_agent_ref_reduces_urls_and_refs() {
        assert_eq!(
            sanitize_agent_ref("https://repo.slopkit.dev/agents/deepwriter@latest"),
            Some(("deepwriter".to_string(), "latest".to_string()))
        );
        assert_eq!(
            sanitize_agent_ref("s3://bucket/agents/deepwriter@stable"),
            Some(("deepwriter".to_string(), "stable".to_string()))
        );
        assert_eq!(
            sanitize_agent_ref("repo/name@v1"),
            Some(("name".to_string(), "v1".to_string()))
        );
        assert_eq!(
            sanitize_agent_ref("deepwriter"),
            Some(("deepwriter".to_string(), "latest".to_string()))
        );
        assert_eq!(
            sanitize_agent_ref("registry/name:1.2"),
            Some(("name".to_string(), "1.2".to_string()))
        );
    }

    #[test]
    fn sanitize_agent_ref_rejects_unsafe_input() {
        assert_eq!(sanitize_agent_ref(""), None);
        assert_eq!(sanitize_agent_ref("/etc/passwd"), None);
        assert_eq!(sanitize_agent_ref("a b"), None);
        assert_eq!(sanitize_agent_ref("..\\evil"), None);
        // A relative traversal still reduces to its safe leaf, matching TS.
        assert_eq!(
            sanitize_agent_ref("../evil"),
            Some(("evil".to_string(), "latest".to_string()))
        );
    }

    #[test]
    fn sanitize_versions() {
        assert_eq!(sanitize_version(Some("1.2.3")), "1.2.3");
        assert_eq!(
            sanitize_version(Some("1.2.3-rc.1+build.5")),
            "1.2.3-rc.1+build.5"
        );
        assert_eq!(sanitize_version(Some("dev")), "dev");
        assert_eq!(sanitize_version(Some("unknown")), "unknown");
        assert_eq!(sanitize_version(Some("1.2")), "unknown");
        assert_eq!(sanitize_version(Some("nightly")), "unknown");
        assert_eq!(sanitize_version(None), "unknown");
    }

    #[test]
    fn sanitize_backend_and_location() {
        assert_eq!(sanitize_backend(Some("nix")), "nix");
        assert_eq!(sanitize_backend(Some("firecracker")), "firecracker");
        assert_eq!(sanitize_backend(Some("qemu")), "unknown");
        assert_eq!(sanitize_runtime_location(Some("hosted")), "hosted");
        assert_eq!(sanitize_runtime_location(Some("elsewhere")), "unknown");
        assert_eq!(
            sanitize_runtime_url(Some("https://127.0.0.1:1")),
            Some("local")
        );
        assert_eq!(
            sanitize_runtime_url(Some("https://rig-runtime.slopkit.dev")),
            Some("remote")
        );
        assert_eq!(sanitize_runtime_url(Some("ftp://x")), None);
        assert_eq!(sanitize_runtime_url(None), None);
    }

    #[test]
    fn error_categories() {
        assert_eq!(error_category(None), AnalyticsErrorCategory::Unknown);
        assert_eq!(
            error_category(Some(&ErrorInfo {
                name: Some("AbortError".into()),
                ..Default::default()
            })),
            AnalyticsErrorCategory::Timeout
        );
        assert_eq!(
            error_category(Some(&ErrorInfo {
                status: Some(401),
                ..Default::default()
            })),
            AnalyticsErrorCategory::PermissionDenied
        );
        assert_eq!(
            error_category(Some(&ErrorInfo {
                status: Some(404),
                ..Default::default()
            })),
            AnalyticsErrorCategory::NotFound
        );
        assert_eq!(
            error_category(Some(&ErrorInfo {
                name: Some("NetworkError".into()),
                ..Default::default()
            })),
            AnalyticsErrorCategory::Network
        );
        assert_eq!(
            error_category(Some(&ErrorInfo {
                code: Some("EINVAL".into()),
                ..Default::default()
            })),
            AnalyticsErrorCategory::InvalidInput
        );
        assert_eq!(
            error_category(Some(&ErrorInfo {
                name: Some("TypeError".into()),
                ..Default::default()
            })),
            AnalyticsErrorCategory::Internal
        );
        assert_eq!(
            error_category(Some(&ErrorInfo {
                name: Some("Mystery".into()),
                ..Default::default()
            })),
            AnalyticsErrorCategory::Unknown
        );
    }

    #[test]
    fn safe_segment_rejects_empty_and_spaces() {
        assert!(safe_segment("deepwriter"));
        assert!(safe_segment("a.b_c-d"));
        assert!(!safe_segment(""));
        assert!(!safe_segment("a b"));
        assert!(!safe_segment("a/b"));
    }
}

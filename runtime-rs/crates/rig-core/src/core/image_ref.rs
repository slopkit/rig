use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::core::error::RigError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ImageKind {
    #[default]
    Agent,
    Layer,
}

impl ImageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageKind::Agent => "agent",
            ImageKind::Layer => "layer",
        }
    }

    /// The kind a bare `agent`/`layer` name denotes — the spelling
    /// [`rig_nix::source::flake_output_kind`] answers with.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "agent" => Some(ImageKind::Agent),
            "layer" => Some(ImageKind::Layer),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub repo: String,
    pub kind: ImageKind,
    pub name: String,
    pub tag: String,
}

/// Host fragment shared by `isImageRepoRef`/`parseImageRef` in the TS source.
const HOST: &str = r"[A-Za-z0-9.-]+\.[A-Za-z0-9.-]+";
/// Single safe path segment (name or tag).
const SEG: &str = r"[A-Za-z0-9._-]+";

fn strip_trailing_slash(value: &str) -> String {
    value.strip_suffix('/').unwrap_or(value).to_string()
}

fn kind_from_plural(plural: &str) -> ImageKind {
    if plural == "layers" {
        ImageKind::Layer
    } else {
        ImageKind::Agent
    }
}

/// Case-insensitive `s3://` or `http(s)://` prefix, as in `isImageRepoRef`.
fn re_ci_scheme() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)^(?:s3|https?)://").unwrap())
}

/// Case-sensitive `s3://`, as in `withHttps`.
fn re_cs_s3() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^s3://").unwrap())
}

/// Case-insensitive `http://` / `https://`, as in `withHttps`.
fn re_ci_http() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)^https?://").unwrap())
}

fn re_host_slash() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(&format!(r"^{HOST}/")).unwrap())
}

fn re_host_only() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(&format!(r"^{HOST}$")).unwrap())
}

fn re_host_kind() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(&format!(r"^({HOST})/(agents|layers)/({SEG})(?::({SEG}))?$")).unwrap()
    })
}

fn re_host_name() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(&format!(r"^({HOST})/({SEG})(?::({SEG}))?$")).unwrap())
}

fn re_slash_kind() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"/(agents|layers)/([^/]+)/([^/]+)$").unwrap())
}

fn re_kind_tail() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"/(agents|layers)/([^/]+)$").unwrap())
}

fn re_at_seg() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(&format!(r"^{SEG}@{SEG}$")).unwrap())
}

fn re_segment_ok() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(&format!(r"^{SEG}$")).unwrap())
}

/// True for s3://, https://, or `host.tld/…` image destinations (not `local/name`).
pub fn is_image_repo_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    if re_ci_scheme().is_match(trimmed) {
        return true;
    }
    re_host_slash().is_match(trimmed)
}

/// `--agent` that should pull from a registry instead of the workspace catalog.
pub fn is_session_image_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_image_repo_ref(trimmed) {
        return true;
    }
    re_at_seg().is_match(trimmed)
}

/// Normalize a repository base: keep `s3://`/`http(s)://` as-is, otherwise
/// prepend `https://` when the value is a `host.tld` (with optional path).
pub fn with_https(repo: &str) -> Result<String, RigError> {
    if re_cs_s3().is_match(repo) || re_ci_http().is_match(repo) {
        return Ok(strip_trailing_slash(repo));
    }
    if re_host_only().is_match(repo) || re_host_slash().is_match(repo) {
        return Ok(format!("https://{}", strip_trailing_slash(repo)));
    }
    Err(RigError::new(format!(
        "image repo must be s3:// or https:// (got '{repo}')"
    )))
}

/// Parse `s3://…/agents/name@tag`, `https://…/agents/name@tag`, `host/name:tag`, or `name@tag`.
pub fn parse_image_ref(
    raw: &str,
    fallback_repo: Option<&str>,
    default_kind: ImageKind,
) -> Result<ImageRef, RigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RigError::new("empty image name"));
    }

    let normalized = strip_trailing_slash(trimmed);
    let at_is_tag = match normalized.rfind('@') {
        Some(i) if i > 0 => !normalized[i..].contains('/'),
        _ => false,
    };
    if !at_is_tag {
        if let Some(caps) = re_slash_kind().captures(&normalized) {
            let whole = caps.get(0).unwrap();
            let kind = kind_from_plural(&caps[1]);
            let name = caps[2].to_string();
            let tag = caps[3].to_string();
            assert_safe_segment("image name", &name)?;
            assert_safe_segment("tag", &tag)?;
            let repo = with_https(&strip_trailing_slash(&normalized[..whole.start()]))?;
            return Ok(ImageRef {
                repo,
                kind,
                name,
                tag,
            });
        }
    }

    if !re_ci_scheme().is_match(trimmed) {
        if let Some(caps) = re_host_kind().captures(trimmed) {
            let name = caps[3].to_string();
            let tag = caps
                .get(4)
                .map(|m| m.as_str().to_string())
                .unwrap_or_else(|| "latest".to_string());
            assert_safe_segment("image name", &name)?;
            assert_safe_segment("tag", &tag)?;
            return Ok(ImageRef {
                repo: format!("https://{}", &caps[1]),
                kind: kind_from_plural(&caps[2]),
                name,
                tag,
            });
        }

        if let Some(caps) = re_host_name().captures(trimmed) {
            let name = caps[2].to_string();
            let tag = caps
                .get(3)
                .map(|m| m.as_str().to_string())
                .unwrap_or_else(|| "latest".to_string());
            assert_safe_segment("image name", &name)?;
            assert_safe_segment("tag", &tag)?;
            return Ok(ImageRef {
                repo: format!("https://{}", &caps[1]),
                kind: default_kind,
                name,
                tag,
            });
        }
    }

    let mut body = trimmed.to_string();
    let mut tag = "latest".to_string();
    if let Some(at) = trimmed.rfind('@') {
        if at > 0 {
            body = trimmed[..at].to_string();
            let rest = &trimmed[at + 1..];
            if !rest.is_empty() {
                tag = rest.to_string();
            }
        }
    }
    assert_safe_segment("tag", &tag)?;

    if let Some(caps) = re_kind_tail().captures(&body) {
        let whole = caps.get(0).unwrap();
        let kind = kind_from_plural(&caps[1]);
        let name = caps[2].to_string();
        assert_safe_segment("image name", &name)?;
        let repo = with_https(&strip_trailing_slash(&body[..whole.start()]))?;
        return Ok(ImageRef {
            repo,
            kind,
            name,
            tag,
        });
    }

    if body.contains('/') || body.contains(':') {
        return Err(RigError::new(format!(
            "invalid image '{raw}' — expected s3://bucket[/prefix]/{{agents|layers}}/name@tag or host/name[:tag]"
        )));
    }
    assert_safe_segment("image name", &body)?;
    let Some(fallback) = fallback_repo else {
        return Err(RigError::new(format!(
            "image '{raw}' has no repository URL — pass s3://…/{{agents|layers}}/{body}@{tag} or configure repositories in $XDG_CONFIG_HOME/rig/config.toml"
        )));
    };
    Ok(ImageRef {
        repo: strip_trailing_slash(fallback),
        kind: ImageKind::Agent,
        name: body,
        tag,
    })
}

pub fn format_image_ref(image_ref: &ImageRef) -> String {
    let kind_dir = match image_ref.kind {
        ImageKind::Agent => "agents",
        ImageKind::Layer => "layers",
    };
    format!(
        "{}/{}/{}@{}",
        strip_trailing_slash(&image_ref.repo),
        kind_dir,
        image_ref.name,
        image_ref.tag
    )
}

/// Single path segment for registry/layer/tag names (no slashes or `..`).
pub fn assert_safe_segment(kind: &str, value: &str) -> Result<(), RigError> {
    if value.is_empty() || value == "." || value == ".." || !re_segment_ok().is_match(value) {
        return Err(RigError::new(format!(
            "invalid {kind} '{value}' — use letters, digits, . _ - only (no path separators)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_refs() {
        assert!(is_image_repo_ref("repo.slopkit.dev/deepwriter:latest"));
        assert!(is_image_repo_ref("https://host/agents/x@latest"));
        assert!(is_image_repo_ref("s3://bucket/agents/x"));
        assert!(is_image_repo_ref("S3://bucket/agents/x"));
        assert!(!is_image_repo_ref("local/gitlab"));
        assert!(!is_image_repo_ref("deepwriter"));
        assert!(is_session_image_ref("deepwriter@latest"));
        assert!(!is_session_image_ref("deepwriter"));
        assert!(!is_session_image_ref(""));
    }

    #[test]
    fn parses_host_and_slash_forms() {
        let r =
            parse_image_ref("repo.slopkit.dev/deepwriter:latest", None, ImageKind::Agent).unwrap();
        assert_eq!(
            (r.repo.as_str(), r.kind, r.name.as_str(), r.tag.as_str()),
            (
                "https://repo.slopkit.dev",
                ImageKind::Agent,
                "deepwriter",
                "latest"
            )
        );
        let l = parse_image_ref(
            "https://repo.slopkit.dev/layers/base@latest",
            None,
            ImageKind::Agent,
        )
        .unwrap();
        assert_eq!(
            (l.kind, l.name.as_str(), l.tag.as_str()),
            (ImageKind::Layer, "base", "latest")
        );
        assert_eq!(
            format_image_ref(&l),
            "https://repo.slopkit.dev/layers/base@latest"
        );
    }

    #[test]
    fn bare_name_without_repo_is_an_error() {
        assert!(parse_image_ref("deepwriter@latest", None, ImageKind::Agent).is_err());
    }

    #[test]
    fn table_of_host_slash_and_at_forms() {
        type ParseCase<'a> = (
            &'a str,
            Option<&'a str>,
            ImageKind,
            &'a str,
            ImageKind,
            &'a str,
            &'a str,
        );
        let cases: &[ParseCase] = &[
            // raw, fallback, default kind, repo, kind, name, tag
            (
                "repo.slopkit.dev/agents/x",
                None,
                ImageKind::Agent,
                "https://repo.slopkit.dev",
                ImageKind::Agent,
                "x",
                "latest",
            ),
            (
                "s3://bucket/prefix/agents/x@1.2.3",
                None,
                ImageKind::Agent,
                "s3://bucket/prefix",
                ImageKind::Agent,
                "x",
                "1.2.3",
            ),
            (
                "https://host/layers/y@dev",
                None,
                ImageKind::Agent,
                "https://host",
                ImageKind::Layer,
                "y",
                "dev",
            ),
            (
                "https://host/agents/x@v1",
                None,
                ImageKind::Layer,
                "https://host",
                ImageKind::Agent,
                "x",
                "v1",
            ),
            (
                "deepwriter@stable",
                Some("https://repo.slopkit.dev"),
                ImageKind::Layer,
                "https://repo.slopkit.dev",
                ImageKind::Agent,
                "deepwriter",
                "stable",
            ),
            (
                "repo.slopkit.dev/agents/x@",
                None,
                ImageKind::Agent,
                "https://repo.slopkit.dev",
                ImageKind::Agent,
                "x",
                "latest",
            ),
        ];
        for (raw, fallback, default_kind, repo, kind, name, tag) in cases {
            let got = parse_image_ref(raw, *fallback, *default_kind).unwrap();
            assert_eq!(got.repo, *repo, "repo for {raw}");
            assert_eq!(got.kind, *kind, "kind for {raw}");
            assert_eq!(got.name, *name, "name for {raw}");
            assert_eq!(got.tag, *tag, "tag for {raw}");
        }
    }

    #[test]
    fn parse_errors_match_ts_text() {
        let e = parse_image_ref("  ", None, ImageKind::Agent).unwrap_err();
        assert_eq!(e.message, "empty image name");

        let e = parse_image_ref("deepwriter@latest", None, ImageKind::Agent).unwrap_err();
        assert_eq!(
            e.message,
            "image 'deepwriter@latest' has no repository URL — pass s3://…/{agents|layers}/deepwriter@latest or configure repositories in $XDG_CONFIG_HOME/rig/config.toml"
        );

        let e = parse_image_ref("a/b:c/d", None, ImageKind::Agent).unwrap_err();
        assert_eq!(
            e.message,
            "invalid image 'a/b:c/d' — expected s3://bucket[/prefix]/{agents|layers}/name@tag or host/name[:tag]"
        );

        let e = parse_image_ref(
            "lib/name@tag",
            Some("https://repo.slopkit.dev"),
            ImageKind::Agent,
        )
        .unwrap_err();
        assert_eq!(
            e.message,
            "invalid image 'lib/name@tag' — expected s3://bucket[/prefix]/{agents|layers}/name@tag or host/name[:tag]"
        );

        let e = parse_image_ref("https://host/layers/y:dev", None, ImageKind::Agent).unwrap_err();
        assert_eq!(
            e.message,
            "invalid image name 'y:dev' — use letters, digits, . _ - only (no path separators)"
        );

        let e = with_https("ftp://host/x").unwrap_err();
        assert_eq!(
            e.message,
            "image repo must be s3:// or https:// (got 'ftp://host/x')"
        );

        let e = assert_safe_segment("tag", "..").unwrap_err();
        assert_eq!(
            e.message,
            "invalid tag '..' — use letters, digits, . _ - only (no path separators)"
        );
    }

    #[test]
    fn assert_safe_segment_rejects_unsafe_values() {
        for bad in ["", ".", "..", "a/b", "a\\b", "a b", "café", "a:b"] {
            assert!(
                assert_safe_segment("image name", bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
        for ok in ["a", "A1", "x.y", "x_y", "x-y", ".hidden", "1.2.3", "..."] {
            assert!(
                assert_safe_segment("image name", ok).is_ok(),
                "expected {ok:?} to be accepted"
            );
        }
    }

    #[test]
    fn with_https_normalizes() {
        assert_eq!(
            with_https("repo.slopkit.dev/").unwrap(),
            "https://repo.slopkit.dev"
        );
        assert_eq!(
            with_https("repo.slopkit.dev").unwrap(),
            "https://repo.slopkit.dev"
        );
        assert_eq!(with_https("https://host/").unwrap(), "https://host");
        assert_eq!(with_https("s3://bucket/").unwrap(), "s3://bucket");
    }
}

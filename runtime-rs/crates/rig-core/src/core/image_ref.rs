use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::core::error::RigError;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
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
    /// `sha256:<hex>` when the ref is pinned to an image digest. A pinned ref
    /// still carries a tag (`latest` unless one was given) for display.
    pub digest: Option<String>,
}

/// Host fragment: a dotted name, optionally with a port, or `localhost[:port]`.
const HOST: &str = r"(?:[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+|localhost)(?::[0-9]+)?";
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

fn plural(kind: ImageKind) -> &'static str {
    match kind {
        ImageKind::Agent => "agents",
        ImageKind::Layer => "layers",
    }
}

/// Case-insensitive `s3://` or `http(s)://` prefix.
fn re_ci_scheme() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)^(?:s3|https?)://").unwrap())
}

/// Case-sensitive `s3://`, as in `with_https`.
fn re_cs_s3() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^s3://").unwrap())
}

/// Case-insensitive `http://` / `https://`, as in `with_https`.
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

/// A bare `name[:tag][#sha256:hex]` with a tag or a digest.
fn re_pinned_bare() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(&format!(
            r"^{SEG}(?::{SEG}(?:#sha256:[0-9a-f]+)?|#sha256:[0-9a-f]+)$"
        ))
        .unwrap()
    })
}

fn re_label() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[A-Za-z0-9_-]+$").unwrap())
}

fn re_segment_ok() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(&format!(r"^{SEG}$")).unwrap())
}

fn re_digest() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^sha256:[0-9a-f]{64}$").unwrap())
}

/// True for s3://, https://, or `host.tld/…` image destinations (not `local/name`).
pub fn is_image_repo_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    if re_ci_scheme().is_match(trimmed) {
        return true;
    }
    re_host_slash().is_match(trimmed)
}

/// `--agent` that should pull from a registry instead of the workspace catalog:
/// a repository ref, or a bare name pinned with `:tag` or `#sha256:…`.
pub fn is_session_image_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_image_repo_ref(trimmed) || crate::oci::registry::is_oci_ref(trimmed) {
        return true;
    }
    re_pinned_bare().is_match(trimmed)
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

fn expected(raw: &str) -> RigError {
    RigError::new(format!(
        "invalid image '{raw}' — expected [registry/]name[:tag][#sha256:digest], \
         https://host/agents/name[/tags/tag], or s3://bucket[/prefix]/agents/name[:tag]"
    ))
}

/// Split `name[:tag][#sha256:hex]` into its parts. Tags default to `latest`.
fn split_name_tag_digest(
    raw: &str,
    leaf: &str,
) -> Result<(String, String, Option<String>), RigError> {
    let (rest, digest) = match leaf.split_once('#') {
        Some((rest, digest)) => (rest, Some(parse_digest(raw, digest)?)),
        None => (leaf, None),
    };
    let (name, tag) = match rest.split_once(':') {
        Some((name, tag)) if !tag.is_empty() => (name, tag),
        Some((name, _)) => (name, "latest"),
        None => (rest, "latest"),
    };
    assert_safe_segment("image name", name)?;
    assert_safe_segment("tag", tag)?;
    Ok((name.to_string(), tag.to_string(), digest))
}

fn parse_digest(raw: &str, digest: &str) -> Result<String, RigError> {
    let digest = digest.to_ascii_lowercase();
    let digest = match digest.strip_prefix("sha256-") {
        Some(hex) => format!("sha256:{hex}"),
        None => digest,
    };
    if !re_digest().is_match(&digest) {
        return Err(RigError::new(format!(
            "invalid digest in '{raw}' — expected sha256:<64 hex digits>"
        )));
    }
    Ok(digest)
}

/// Parse an image ref:
///
/// - `name[:tag][#sha256:hex]`, which uses `fallback_repo`;
/// - `host[/path]/name[:tag]` and `host[/path]/{agents|layers}/name[:tag]`;
/// - `https://host[/prefix]/{agents|layers}/name[/tags/tag|/digests/sha256-hex]`
///   (the card URL) or `…/name[:tag][#sha256:hex]`;
/// - `s3://bucket[/prefix]/{agents|layers}/name[:tag]` (or the `/tags/` form).
///
/// `@` is not part of an image ref: it names a runner in an address.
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
    let has_scheme = re_ci_scheme().is_match(&normalized);
    let path_start = if has_scheme {
        normalized.find("://").map(|i| i + 3).unwrap_or(0)
    } else {
        0
    };
    if normalized[path_start..].contains('@') {
        return Err(RigError::new(format!(
            "invalid image '{raw}' — tags use ':' (name:tag); '@' names a runner"
        )));
    }

    let segments: Vec<&str> = normalized[path_start..].split('/').collect();
    if segments.iter().any(|s| s.is_empty()) {
        return Err(expected(raw));
    }
    // The ref is the URL that is fetched and the key it is recorded and
    // matched under, so no segment may be one a URL normalizes away or
    // decodes into another: `.`, `..`, percent escapes, a host with a
    // trailing dot. `repo/agency-x/../agents/y` fetched `agents/y` but was
    // recorded, and matched, as a repository under `agency-x`.
    if segments.len() > 1 || has_scheme {
        assert_plain_ref(raw, &segments, &normalized[..path_start])?;
    }

    // `…/{agents|layers}/name/tags/tag` and `…/digests/sha256-hex`: the card path.
    if segments.len() >= 4 {
        let n = segments.len();
        if matches!(segments[n - 4], "agents" | "layers")
            && matches!(segments[n - 2], "tags" | "digests")
        {
            let repo_end = segments[..n - 4].join("/");
            let repo = repo_base(&normalized[..path_start], &repo_end, raw)?;
            let name = segments[n - 3];
            assert_safe_segment("image name", name)?;
            let (tag, digest) = if segments[n - 2] == "tags" {
                assert_safe_segment("tag", segments[n - 1])?;
                (segments[n - 1].to_string(), None)
            } else {
                (
                    "latest".to_string(),
                    Some(parse_digest(raw, segments[n - 1])?),
                )
            };
            return Ok(ImageRef {
                repo,
                kind: kind_from_plural(segments[n - 4]),
                name: name.to_string(),
                tag,
                digest,
            });
        }
    }

    let leaf = segments[segments.len() - 1];
    if segments.len() == 1 {
        if has_scheme {
            return Err(expected(raw));
        }
        let (name, tag, digest) = split_name_tag_digest(raw, leaf)?;
        let Some(fallback) = fallback_repo else {
            return Err(RigError::new(format!(
                "image '{raw}' has no repository URL — pass https://host/agents/{name}, \
                 s3://bucket/agents/{name}, or configure repositories in \
                 $XDG_CONFIG_HOME/rig/config.toml"
            )));
        };
        return Ok(ImageRef {
            repo: strip_trailing_slash(fallback),
            kind: ImageKind::Agent,
            name,
            tag,
            digest,
        });
    }

    // A path ref needs a repository: a scheme, or a host as its first segment.
    if !has_scheme && !re_host_only().is_match(segments[0]) {
        return Err(expected(raw));
    }
    let (name, tag, digest) = split_name_tag_digest(raw, leaf)?;
    let n = segments.len();
    let (repo_segments, kind) = if n >= 3 && matches!(segments[n - 2], "agents" | "layers") {
        (&segments[..n - 2], kind_from_plural(segments[n - 2]))
    } else if has_scheme && !(n >= 2 && matches!(segments[n - 2], "agents" | "layers")) {
        // A URL must name its collection; a host shorthand need not.
        return Err(expected(raw));
    } else {
        (&segments[..n - 1], default_kind)
    };
    for segment in repo_segments.iter().skip(1) {
        if segment.contains(':') || segment.contains('#') {
            return Err(expected(raw));
        }
    }
    let repo = repo_base(&normalized[..path_start], &repo_segments.join("/"), raw)?;
    Ok(ImageRef {
        repo,
        kind,
        name,
        tag,
        digest,
    })
}

/// Every segment of a path ref is plain: the host a dotted name (with an
/// optional port), or a bucket for `s3://`, and every other segment
/// [`SEG`] without `.` or `..`. The leaf's `:tag` and `#digest` are checked
/// with the name.
fn assert_plain_ref(raw: &str, segments: &[&str], scheme: &str) -> Result<(), RigError> {
    let host = segments[0];
    let host_ok = if scheme.is_empty() {
        re_host_only().is_match(host)
    } else {
        // A URL may name a single-label host (`https://cache`) or a bucket.
        let (name, port) = host.split_once(':').unwrap_or((host, ""));
        !name.is_empty()
            && name
                .split('.')
                .all(|label| !label.is_empty() && re_label().is_match(label))
            && port.bytes().all(|b| b.is_ascii_digit())
            && (port.is_empty() || !host.ends_with(':'))
    };
    if !host_ok {
        return Err(expected(raw));
    }
    let n = segments.len();
    for (i, segment) in segments.iter().enumerate().skip(1) {
        let path_part = if i + 1 == n {
            // `name[:tag][#sha256:…]`: the name before any `:` or `#`.
            segment.split([':', '#']).next().unwrap_or("")
        } else {
            segment
        };
        if path_part.is_empty()
            || path_part == "."
            || path_part == ".."
            || !re_segment_ok().is_match(path_part)
        {
            return Err(expected(raw));
        }
    }
    Ok(())
}

fn repo_base(scheme: &str, rest: &str, raw: &str) -> Result<String, RigError> {
    if rest.is_empty() {
        return Err(expected(raw));
    }
    if scheme.is_empty() {
        with_https(rest)
    } else {
        Ok(format!("{scheme}{rest}"))
    }
}

/// The canonical identity of an image: its card location,
/// `<repo>/<agents|layers>/<name>/tags/<tag>` (or `/digests/sha256-<hex>`).
pub fn format_image_ref(image_ref: &ImageRef) -> String {
    format!(
        "{}/{}",
        strip_trailing_slash(&image_ref.repo),
        image_path(image_ref)
    )
}

/// `<agents|layers>/<name>/tags/<tag>`, or `/digests/sha256-<hex>` when pinned.
pub fn image_path(image_ref: &ImageRef) -> String {
    match &image_ref.digest {
        Some(digest) => format!(
            "{}/{}/digests/{}",
            plural(image_ref.kind),
            image_ref.name,
            digest.replacen(':', "-", 1)
        ),
        None => format!(
            "{}/{}/tags/{}",
            plural(image_ref.kind),
            image_ref.name,
            image_ref.tag
        ),
    }
}

/// What a person types for this image: `name:tag` (or `name#sha256:…`) when the
/// repository is `default_repo`, else `host/name:tag` / the full URL.
pub fn short_image_ref(image_ref: &ImageRef, default_repo: Option<&str>) -> String {
    let leaf = match &image_ref.digest {
        Some(digest) => format!("{}#{digest}", image_ref.name),
        None => format!("{}:{}", image_ref.name, image_ref.tag),
    };
    let leaf = match image_ref.kind {
        ImageKind::Agent => leaf,
        ImageKind::Layer => format!("layers/{leaf}"),
    };
    let repo = strip_trailing_slash(&image_ref.repo);
    if default_repo.map(strip_trailing_slash).as_deref() == Some(repo.as_str()) {
        return match image_ref.kind {
            ImageKind::Agent => leaf,
            ImageKind::Layer => format!("layer:{}", &leaf["layers/".len()..]),
        };
    }
    match repo.strip_prefix("https://") {
        Some(host) => format!("{host}/{leaf}"),
        None => format!("{repo}/{leaf}"),
    }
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

    const DIGEST: &str = "sha256:9f3c000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn classifies_refs() {
        assert!(is_image_repo_ref("repo.slopkit.dev/deepwriter:latest"));
        assert!(is_image_repo_ref("https://host/agents/x/tags/latest"));
        assert!(is_image_repo_ref("s3://bucket/agents/x"));
        assert!(is_image_repo_ref("S3://bucket/agents/x"));
        assert!(!is_image_repo_ref("local/gitlab"));
        assert!(!is_image_repo_ref("deepwriter"));
        assert!(is_session_image_ref("deepwriter:latest"));
        assert!(is_session_image_ref(&format!("deepwriter#{DIGEST}")));
        assert!(!is_session_image_ref("deepwriter"));
        assert!(!is_session_image_ref("deepwriter@latest"));
        assert!(!is_session_image_ref(""));
    }

    #[test]
    fn table_of_forms() {
        type Case<'a> = (
            &'a str,
            Option<&'a str>,
            ImageKind,
            &'a str,
            ImageKind,
            &'a str,
            &'a str,
        );
        let def = Some("https://repo.slopkit.dev");
        let cases: &[Case] = &[
            // raw, fallback, default kind → repo, kind, name, tag
            (
                "deepwriter",
                def,
                ImageKind::Layer,
                "https://repo.slopkit.dev",
                ImageKind::Agent,
                "deepwriter",
                "latest",
            ),
            (
                "deepwriter:v2",
                def,
                ImageKind::Agent,
                "https://repo.slopkit.dev",
                ImageKind::Agent,
                "deepwriter",
                "v2",
            ),
            (
                "repo.slopkit.dev/deepwriter:latest",
                None,
                ImageKind::Agent,
                "https://repo.slopkit.dev",
                ImageKind::Agent,
                "deepwriter",
                "latest",
            ),
            (
                "ghcr.io/acme/deepwriter:v2",
                None,
                ImageKind::Agent,
                "https://ghcr.io/acme",
                ImageKind::Agent,
                "deepwriter",
                "v2",
            ),
            (
                "localhost:5000/deepwriter",
                None,
                ImageKind::Agent,
                "https://localhost:5000",
                ImageKind::Agent,
                "deepwriter",
                "latest",
            ),
            (
                "repo.slopkit.dev/agents/x",
                None,
                ImageKind::Layer,
                "https://repo.slopkit.dev",
                ImageKind::Agent,
                "x",
                "latest",
            ),
            (
                "repo.slopkit.dev/layers/base:dev",
                None,
                ImageKind::Agent,
                "https://repo.slopkit.dev",
                ImageKind::Layer,
                "base",
                "dev",
            ),
            (
                "https://host/layers/y/tags/dev",
                None,
                ImageKind::Agent,
                "https://host",
                ImageKind::Layer,
                "y",
                "dev",
            ),
            (
                "https://host/prefix/agents/x/tags/v1/",
                None,
                ImageKind::Layer,
                "https://host/prefix",
                ImageKind::Agent,
                "x",
                "v1",
            ),
            (
                "https://host/agents/x:v3",
                None,
                ImageKind::Layer,
                "https://host",
                ImageKind::Agent,
                "x",
                "v3",
            ),
            (
                "https://host/agents/x",
                None,
                ImageKind::Layer,
                "https://host",
                ImageKind::Agent,
                "x",
                "latest",
            ),
            (
                "s3://bucket/prefix/agents/x:1.2.3",
                None,
                ImageKind::Agent,
                "s3://bucket/prefix",
                ImageKind::Agent,
                "x",
                "1.2.3",
            ),
            (
                "s3://bucket/agents/x/tags/1",
                None,
                ImageKind::Agent,
                "s3://bucket",
                ImageKind::Agent,
                "x",
                "1",
            ),
            (
                "repo.slopkit.dev/agents/x:",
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
            assert_eq!(got.digest, None, "digest for {raw}");
        }
    }

    #[test]
    fn digests() {
        let r = parse_image_ref(
            &format!("deepwriter#{DIGEST}"),
            Some("https://repo.slopkit.dev"),
            ImageKind::Agent,
        )
        .unwrap();
        assert_eq!(r.digest.as_deref(), Some(DIGEST));
        assert_eq!(
            format_image_ref(&r),
            format!(
                "https://repo.slopkit.dev/agents/deepwriter/digests/{}",
                DIGEST.replace(':', "-")
            )
        );
        let back = parse_image_ref(&format_image_ref(&r), None, ImageKind::Agent).unwrap();
        assert_eq!(back, r);
        let e = parse_image_ref("x#sha256:zz", Some("https://r"), ImageKind::Agent).unwrap_err();
        assert!(e.message.contains("invalid digest"), "{}", e.message);
    }

    #[test]
    fn format_round_trips() {
        for raw in [
            "https://repo.slopkit.dev/layers/base/tags/latest",
            "https://host/prefix/agents/x/tags/v1",
            "s3://bucket/agents/x/tags/1",
        ] {
            let r = parse_image_ref(raw, None, ImageKind::Agent).unwrap();
            assert_eq!(format_image_ref(&r), raw);
        }
    }

    #[test]
    fn short_form() {
        let def = Some("https://repo.slopkit.dev");
        let r = parse_image_ref("deepwriter:v2", def, ImageKind::Agent).unwrap();
        assert_eq!(short_image_ref(&r, def), "deepwriter:v2");
        let r = parse_image_ref("repo.slopkit.dev/layers/base", None, ImageKind::Agent).unwrap();
        assert_eq!(short_image_ref(&r, def), "layer:base:latest");
        let r = parse_image_ref("ghcr.io/acme/x:1", None, ImageKind::Agent).unwrap();
        assert_eq!(short_image_ref(&r, def), "ghcr.io/acme/x:1");
    }

    #[test]
    fn a_ref_names_exactly_the_url_it_fetches() {
        // Each of these fetches, or is recorded as, a path other than the one
        // it spells; `..` reached `agents/gitlab-only` while it was matched
        // as a repository under `agency-x`.
        for bad in [
            "repo.slopkit.dev/agency-x/../agents/gitlab-only:latest",
            "repo.slopkit.dev/agency-x/./gitlab-only",
            "https://repo.slopkit.dev/agency-x/../agents/gitlab-only",
            "https://repo.slopkit.dev/agents/agency-x/../gitlab-only/tags/latest",
            "repo.slopkit.dev/agency-x/%2e%2e/agents/gitlab-only",
            "repo.slopkit.dev/agency-%78/gitlab-only",
            "https://repo.slopkit.dev/agents/agency-%2E%2E/tags/latest",
            "repo.slopkit.dev//agency-x",
            "repo.slopkit.dev./agency-x",
            "https://repo.slopkit.dev./agents/agency-x",
            "repo.slopkit.dev/agency-x/..",
            "repo.slopkit.dev/agency-x/..:latest",
            "repo.slopkit.dev/agents/agency-x/tags/..",
            "repo.slopkit.dev\\agency-x/y",
            "s3://bucket./agents/x",
        ] {
            assert!(
                parse_image_ref(bad, Some("https://repo.slopkit.dev"), ImageKind::Agent).is_err(),
                "{bad} must be refused"
            );
        }
        for ok in [
            "repo.slopkit.dev/agency-x",
            "repo.slopkit.dev/agents/agency-x:1.2",
            "https://repo.slopkit.dev/agents/agency-x/tags/latest",
            "localhost:5000/team/x:dev",
            "s3://bucket/agents/x",
        ] {
            parse_image_ref(ok, Some("https://repo.slopkit.dev"), ImageKind::Agent)
                .unwrap_or_else(|e| panic!("{ok}: {}", e.message));
        }
    }

    #[test]
    fn errors_name_the_problem() {
        let e = parse_image_ref("  ", None, ImageKind::Agent).unwrap_err();
        assert_eq!(e.message, "empty image name");

        let e = parse_image_ref("deepwriter@latest", None, ImageKind::Agent).unwrap_err();
        assert_eq!(
            e.message,
            "invalid image 'deepwriter@latest' — tags use ':' (name:tag); '@' names a runner"
        );

        let e = parse_image_ref("deepwriter:latest", None, ImageKind::Agent).unwrap_err();
        assert!(e.message.contains("has no repository URL"), "{}", e.message);

        for bad in ["lib/name:tag", "a/b:c/d", "https://host/x", "https://host"] {
            let e = parse_image_ref(bad, Some("https://r"), ImageKind::Agent).unwrap_err();
            assert!(
                e.message.starts_with("invalid image"),
                "{bad}: {}",
                e.message
            );
        }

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

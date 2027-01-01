//! Session-name derivation from an image ref or address.
//!
//! The one rule both the CLI (`rig run`) and the runtime use when they turn an
//! image reference into a session name. Allocation (`image` → `image-alpha`)
//! stays in the runtime: only what a reference names lives here.

/// The agent name in an image ref or address: the last path segment (or the
/// name before `/tags/` / `/digests/` in a card URL), without `:tag`,
/// `#digest`, or an `@runner` suffix.
pub fn image_name_base(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("image name is empty".to_string());
    }
    let after_scheme = trimmed.find("://").map(|i| i + 3).unwrap_or(0);
    let body = &trimmed[after_scheme..];
    let body = body.split('@').next().unwrap_or(body);
    let body = body.split('#').next().unwrap_or(body);
    let body = body.trim_end_matches('/');
    let segments: Vec<&str> = body.split('/').collect();
    let n = segments.len();
    let leaf = if n >= 3 && matches!(segments[n - 2], "tags" | "digests") {
        segments[n - 3]
    } else {
        segments[n - 1]
    };
    let leaf = match leaf.rfind(':') {
        Some(colon) => &leaf[..colon],
        None => leaf,
    };
    let leaf: String = leaf
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    if leaf.is_empty() {
        return Err(format!("cannot derive a session name from '{raw}'"));
    }
    Ok(leaf)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Forms both the CLI and the runtime accept: the shared rule gives the
    /// runtime's name for each.
    #[test]
    fn shared_name_derivation_parity_table() {
        // The CLI's previous parse-then-tag-strip rule, kept to prove which
        // inputs it derived differently.
        fn old_cli_name(image: &str) -> String {
            use crate::core::image_ref::{parse_image_ref, ImageKind};
            if let Ok(parsed) = parse_image_ref(
                image,
                Some("https://repositories.invalid"),
                ImageKind::Agent,
            ) {
                return parsed.name;
            }
            let tail = image.rsplit('/').next().unwrap_or(image);
            let tail = tail.split('#').next().unwrap_or(tail);
            tail.split(':').next().unwrap_or(tail).to_string()
        }

        // inputs whose old CLI result changes, with the class and the shared
        // rule's reason for the new one.
        let changed: &[(&str, &str, &str)] = &[
            // A /tags/ or /digests/ marker the CLI's card parser did not accept.
            ("host.io/tags/x", "host.io", "tags marker"),
            ("https://host.io/tags/x", "host.io", "tags marker"),
            (
                "s3://bucket/x/digests/sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "x",
                "digests marker",
            ),
            ("host.io/x/digests/y", "x", "digests marker"),
            ("host.io/x#junk/y", "x", "digest suffix before a later segment"),
            // Characters the runtime filters out of the leaf.
            ("deepwriter!", "deepwriter", "filtered leaf character"),
            ("deep writer", "deepwriter", "filtered leaf whitespace"),
            // An @ suffix.
            ("deepwriter@local", "deepwriter", "@ suffix"),
            ("ghcr.io/acme/deepwriter@local", "deepwriter", "@ suffix"),
            // Repeated trailing slashes.
            ("deepwriter//", "deepwriter", "repeated trailing slashes"),
            (
                "https://host/agents/deepwriter//",
                "deepwriter",
                "repeated trailing slashes",
            ),
        ];

        let unchanged: &[(&str, &str)] = &[
            ("deepwriter", "deepwriter"),
            ("deepwriter:v2", "deepwriter"),
            ("deepwriter:stable", "deepwriter"),
            ("repo.slopkit.dev/agents/deepwriter:latest", "deepwriter"),
            ("ghcr.io/acme/deepwriter:v2", "deepwriter"),
            (
                "https://repo.slopkit.dev/agents/deepwriter/tags/latest",
                "deepwriter",
            ),
            (
                "https://repo.slopkit.dev/agents/deepwriter/digests/sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "deepwriter",
            ),
            ("repo.slopkit.dev/agents/x:1.2.3", "x"),
        ];

        for (raw, expected) in unchanged {
            assert_eq!(
                image_name_base(raw).unwrap(),
                *expected,
                "shared name for {raw}"
            );
            assert_eq!(old_cli_name(raw), *expected, "old CLI name for {raw}");
        }
        for (raw, expected, reason) in changed {
            assert_eq!(
                image_name_base(raw).unwrap(),
                *expected,
                "shared name for {raw} ({reason})"
            );
            assert_ne!(
                old_cli_name(raw),
                *expected,
                "old CLI should disagree for {raw} ({reason})"
            );
        }
    }

    #[test]
    fn refuses_inputs_that_derive_nothing() {
        assert_eq!(image_name_base("").unwrap_err(), "image name is empty");
        assert_eq!(
            image_name_base("!!!"),
            Err("cannot derive a session name from '!!!'".to_string())
        );
        assert_eq!(image_name_base("deepwriter"), Ok("deepwriter".to_string()));
    }
}

//! Default session names: the image name, then image-<word> in a fixed order.
//! Ported from `runtime/src/session-names.ts`.

use std::collections::HashSet;

pub const SESSION_NAME_SERIES: [&str; 26] = [
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
    "kilo", "lima", "mike", "november", "oscar", "papa", "quebec", "romeo", "sierra", "tango",
    "uniform", "victor", "whiskey", "xray", "yankee", "zulu",
];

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

/// `base`, then `base-alpha` … `base-zulu`, then `base-alpha-alpha`, …
pub fn allocate_from_base(base: &str, taken: &HashSet<String>) -> Option<String> {
    if !taken.contains(base) {
        return Some(base.to_string());
    }
    let n = SESSION_NAME_SERIES.len();
    let mut depth = 1usize;
    loop {
        let mut counter = 0usize;
        let total = n.checked_pow(depth as u32)?;
        while counter < total {
            let mut words = Vec::with_capacity(depth);
            let mut x = counter;
            for _ in 0..depth {
                words.push(SESSION_NAME_SERIES[x % n]);
                x /= n;
            }
            words.reverse();
            let candidate = format!("{base}-{}", words.join("-"));
            if !taken.contains(&candidate) {
                return Some(candidate);
            }
            counter += 1;
        }
        depth += 1;
    }
}

pub fn allocate_session_name(image: &str, taken: &HashSet<String>) -> Result<String, String> {
    let base = image_name_base(image)?;
    allocate_from_base(&base, taken)
        .ok_or_else(|| format!("could not allocate a session name for '{base}'"))
}

/// `canonical` or `canonical-alpha` / `canonical-alpha-bravo` / …
pub fn is_nato_sibling(canonical: &str, name: &str) -> bool {
    if name == canonical {
        return true;
    }
    let Some(rest) = name.strip_prefix(&format!("{canonical}-")) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('-').collect();
    !parts.is_empty() && parts.iter().all(|part| SESSION_NAME_SERIES.contains(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_name_base() {
        assert_eq!(image_name_base("deepwriter").unwrap(), "deepwriter");
        assert_eq!(
            image_name_base("repo.slopkit.dev/agents/deepwriter:latest").unwrap(),
            "deepwriter"
        );
        assert_eq!(image_name_base("deepwriter:stable").unwrap(), "deepwriter");
        assert!(image_name_base("").is_err());
    }

    #[test]
    fn allocates_nato_siblings() {
        let mut taken = HashSet::new();
        taken.insert("deepwriter".to_string());
        assert_eq!(
            allocate_from_base("deepwriter", &taken),
            Some("deepwriter-alpha".into())
        );
        taken.insert("deepwriter-alpha".to_string());
        assert_eq!(
            allocate_from_base("deepwriter", &taken),
            Some("deepwriter-bravo".into())
        );
    }

    #[test]
    fn detects_nato_siblings() {
        assert!(is_nato_sibling("x", "x"));
        assert!(is_nato_sibling("x", "x-alpha"));
        assert!(is_nato_sibling("x", "x-alpha-bravo"));
        assert!(!is_nato_sibling("x", "y-alpha"));
        assert!(!is_nato_sibling("x", "x-nope"));
    }
}

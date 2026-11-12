//! Constant-time comparison for a credential the runtime checks itself.
//!
//! A guess is compared against the configured secret, so returning early on the
//! first differing byte would tell an attacker how much of the guess was right.
//! Token validation and webhook auth each carried this loop; the day one of
//! them grew a shortcut, only that path would have leaked.

/// True when `a` and `b` are equal, without leaking where they first differ.
///
/// A length mismatch answers `false` at once, which reveals the length and
/// nothing else. The presenter picked that length, so it tells them nothing.
pub(crate) fn eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::eq;

    #[test]
    fn only_an_equal_pair_matches() {
        assert!(eq("", ""));
        assert!(eq("s3cret", "s3cret"));
        assert!(!eq("s3cret", "s3cres"));
        assert!(!eq("s3cret", "s3cret "));
        assert!(!eq("s3cret", "S3CRET"));
        assert!(!eq("", "s3cret"));
    }
}

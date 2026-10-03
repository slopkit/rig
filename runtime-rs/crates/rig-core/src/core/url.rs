//! URL helpers shared by the CLI and the runtime client.

/// True when a URL points at loopback (`localhost`, `127.0.0.0/8`, `::1`) or
/// cannot be parsed (matching the TypeScript fallback).
pub fn is_local_url(url: &str) -> bool {
    match url::Url::parse(url) {
        Ok(parsed) => match parsed.host() {
            Some(url::Host::Domain(domain)) => domain == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => true,
        },
        Err(_) => true,
    }
}

/// Percent-encode one URL path segment exactly like JavaScript's
/// `encodeURIComponent`: a space becomes `%20` (not `+`) and the unreserved
/// plus sub-delimiter set `-_.!~*'()` stays literal. UTF-8 bytes not in that
/// set are uppercase-hex escaped.
pub fn encode_path_segment(value: &str) -> String {
    const KEEP: &[u8] = b"-_.!~*'()";
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || KEEP.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_encode_uri_component() {
        assert_eq!(encode_path_segment("review-mr-42"), "review-mr-42");
        assert_eq!(encode_path_segment("a b"), "a%20b");
        assert_eq!(encode_path_segment("a+b"), "a%2Bb");
        assert_eq!(encode_path_segment("~!*'()"), "~!*'()");
        assert_eq!(encode_path_segment("a/b"), "a%2Fb");
        assert_eq!(encode_path_segment("café"), "caf%C3%A9");
        assert_eq!(encode_path_segment("[::1]"), "%5B%3A%3A1%5D");
    }
}

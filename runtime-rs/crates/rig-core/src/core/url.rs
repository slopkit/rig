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

/// Percent-decode `value`, the one decoder the tree has.
///
/// Byte-accurate and lossy on the way out: `%C3%A9` is the two bytes of `é`, so
/// a UTF-8 sequence decodes back to the character that was escaped, and a byte
/// that is not UTF-8 becomes `U+FFFD` instead of failing. An escape that is not
/// two hex digits — `%zz`, a lone trailing `%`, or a `%` followed by a byte a
/// `&str` cannot slice through like `%aé` — is left as written. Input is read as
/// bytes throughout, so no input panics.
///
/// `+` stays a literal `+` here. Only [`form_component`] reads it as a space.
pub fn percent_decode(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .into_owned()
}

/// Percent-decode one `application/x-www-form-urlencoded` component: `+` means
/// space, and everything else is [`percent_decode`].
///
/// The space substitution happens first so an escaped `%2B` still arrives as a
/// literal `+`. Call this for form bodies only — a query value or a filename
/// keeps its `+`.
pub fn form_component(value: &str) -> String {
    percent_decode(&value.replace('+', " "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_percent_escapes_as_utf8() {
        assert_eq!(percent_decode("ren%C3%A9e"), "renée");
        assert_eq!(percent_decode("a%2Bb"), "a+b");
        assert_eq!(percent_decode("plain"), "plain");
    }

    #[test]
    fn leaves_a_malformed_escape_as_written() {
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("50%2"), "50%2");
        assert_eq!(percent_decode("%aé"), "%aé");
        assert_eq!(percent_decode("%FF"), "\u{fffd}");
    }

    #[test]
    fn keeps_plus_literal_unless_it_is_a_form_component() {
        assert_eq!(percent_decode("a+b"), "a+b");
        assert_eq!(form_component("a+b"), "a b");
        assert_eq!(form_component("a%2Bb"), "a+b");
        assert_eq!(form_component("ren%C3%A9e"), "renée");
    }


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

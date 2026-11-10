//! The generated geometric avatar, used when an agent has no image of its own.
//!
//! `publish` writes it as `avatar.svg` beside the card and the hosted UI serves
//! it at `/avatars/<name>.svg`; both render the same mark, so the hash and the
//! colors live here.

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

#[cfg(test)]
mod tests {
    use super::*;

    /// The mark `rig publish` writes for the `deepwriter` example agent.
    const EXPECTED_MARK: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 128 128\">\n  \
<rect width=\"128\" height=\"128\" fill=\"#11100c\"/>\n  \
<circle cx=\"64\" cy=\"64\" r=\"40\" fill=\"hsl(185 42% 42%)\"/>\n  \
<rect x=\"28\" y=\"54\" width=\"72\" height=\"20\" rx=\"6\" fill=\"hsl(225 50% 62%)\"/>\n\
</svg>";

    #[test]
    fn svg_avatar_is_deterministic() {
        assert_eq!(svg_avatar("deepwriter"), svg_avatar("deepwriter"));
        assert_ne!(svg_avatar("a"), svg_avatar("b"));
    }

    #[test]
    fn svg_avatar_matches_the_published_mark() {
        let rendered = String::from_utf8(svg_avatar("deepwriter")).unwrap();
        assert_eq!(rendered, EXPECTED_MARK);
    }
}

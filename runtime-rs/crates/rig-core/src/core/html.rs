//! The chrome both Rust page families share.
//!
//! `rig-runtime` renders the hosted session pages; `rig-cli` renders the artifact
//! cards and the repo home page. Both used to carry their own copy of this text,
//! and the copies drifted: the same `'` was `&#x27;` on a session page and
//! `&#39;` on a card, and a brand edit was two edits in two crates with nothing
//! failing when one was missed. Every piece below therefore has exactly one
//! definition and both families call it.
//!
//! The document head and the site header are not here yet; they follow once the
//! tokens and the marks are settled.

use html_escape::encode_quoted_attribute;

/// Escape one value for HTML text or a double-quoted attribute.
///
/// This delegates to `html_escape::encode_quoted_attribute`, the one encoder in
/// that crate that reproduces the bytes both page families interpolate. Its
/// neighbours are the trap, not the entity table: `encode_text` leaves `"` alone
/// and both renderers interpolate escaped values into double-quoted attributes
/// (attribute injection), while `encode_safe` also escapes `/` and would rewrite
/// every URL in the output.
pub fn esc(value: &str) -> String {
    encode_quoted_attribute(value).into_owned()
}

/// The `<style>` payload: the shared tokens and reset, then the page's own rules.
///
/// The order is the contract. The runtime's detail page overrides `html`, and
/// its rule only wins because it lands after the base `html, body` rule here.
///
/// One CSS argument on purpose: a second one would mean the two families had
/// started keeping separate layers again.
pub fn style_block(page_css: &str) -> String {
    format!("{CHROME_CSS}{page_css}")
}

/// Declares the brand hexes once, and everything that has to agree with them.
///
/// Stable Rust cannot interpolate one `const` into another `&'static str`, so the
/// token block and both marks are built with `concat!` from a single pair of
/// literals. A brand colour is therefore written down once, and the gradient
/// stops cannot drift from the CSS tokens.
macro_rules! brand_assets {
    ($primary:literal, $secondary:literal) => {
        /// The primary brand colour, also `--rig-primary`. A page that needs the
        /// accent as a value (an inline SVG fill, a generated image) asks here
        /// instead of writing the hex down again.
        pub const RIG_PRIMARY: &str = $primary;

        /// The deep brand colour, also `--rig-secondary`.
        pub const RIG_SECONDARY: &str = $secondary;

        /// The `:root` tokens plus the reset every rig page starts from.
        ///
        /// `--vk-navbar-max-width` is declared here although only the runtime
        /// reads it: a card carrying one unused variable is cheaper than a
        /// second token block.
        pub const CHROME_CSS: &str = concat!(
            r#"
:root {
  --font-display: "Bricolage Grotesque", ui-sans-serif, system-ui, sans-serif;
  --rig-primary: "#,
            $primary,
            r#";
  --rig-secondary: "#,
            $secondary,
            r#";
  --page-bg: #0a0c10;
  --text: #e8e8ec;
  --text-muted: #8b92a0;
  --surface: #12151c;
  --surface-border: #252a36;
  --surface-divider: #1e232d;
  --vk-color-primary: var(--rig-primary);
  --vk-color-primary-hover: #a3e635;
  --vk-color-accent: var(--rig-secondary);
  --vk-gradient-brand-end: var(--rig-secondary);
  --vk-navbar-max-width: 80rem;
  color-scheme: dark;
}
*, *::before, *::after { box-sizing: border-box; }
html, body { margin: 0; min-height: 100vh; }
body {
  font-family: ui-sans-serif, system-ui, sans-serif;
  font-size: 1rem;
  line-height: 1.5;
  color: var(--text);
  background:
    radial-gradient(ellipse 80% 45% at 50% -5%, color-mix(in srgb, var(--rig-primary) 18%, transparent), transparent),
    var(--page-bg);
}
"#,
        );

        /// The runtime navbar mark: an 80×80 line motif.
        pub const MARK_RIG: &str = concat!(
            r##"<svg viewBox="0 0 80 80" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
  <rect width="80" height="80" rx="20" fill="url(#rig-nav)"/>
  <rect x="38" y="16" width="4" height="48" rx="1.5" fill="#fff"/>
  <rect x="20" y="24" width="40" height="3.5" rx="1.75" fill="#fff" fill-opacity="0.95"/>
  <rect x="24" y="36" width="32" height="3.5" rx="1.75" fill="#fff" fill-opacity="0.8"/>
  <rect x="28" y="48" width="24" height="3.5" rx="1.75" fill="#fff" fill-opacity="0.65"/>
  <rect x="16" y="62" width="48" height="6" rx="2" fill="#fff" fill-opacity="0.92"/>
  <defs>
    <linearGradient id="rig-nav" x1="12" y1="10" x2="68" y2="70" gradientUnits="userSpaceOnUse">
"##,
            "      <stop stop-color=\"",
            $primary,
            "\"/>\n      <stop offset=\"1\" stop-color=\"",
            $secondary,
            "\"/>\n",
            r##"    </linearGradient>
  </defs>
</svg>"##,
        );

        /// The card header mark: a 96×96 `SK` monogram.
        pub const MARK_SLOPKIT: &str = concat!(
            r##"<span class="logo-mark" aria-hidden="true">
  <svg viewBox="0 0 96 96" fill="none" xmlns="http://www.w3.org/2000/svg">
    <rect width="96" height="96" rx="22" fill="url(#brand-grad)"/>
    <text x="48" y="50" text-anchor="middle" dominant-baseline="middle" fill="#fff" font-family="ui-sans-serif, system-ui, sans-serif" font-weight="800" font-size="38" letter-spacing="-0.08em">SK</text>
"##,
            "    <circle cx=\"32\" cy=\"74\" r=\"3.5\" fill=\"",
            $primary,
            "\"/>\n",
            r##"    <circle cx="48" cy="74" r="3.5" fill="#fff" fill-opacity="0.85"/>
    <circle cx="64" cy="74" r="3.5" fill="#a855f7"/>
    <defs>
      <linearGradient id="brand-grad" x1="14" y1="10" x2="82" y2="86" gradientUnits="userSpaceOnUse">
"##,
            "        <stop stop-color=\"",
            $primary,
            "\"/>\n        <stop offset=\"1\" stop-color=\"",
            $secondary,
            "\"/>\n",
            r##"      </linearGradient>
    </defs>
  </svg>
</span>"##,
        );
    };
}

brand_assets!("#84cc16", "#4d7c0f");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esc_writes_all_five_entities() {
        // The output both page families now share: `'` is `&#x27;`, not `&#39;`.
        assert_eq!(
            esc("<a & \"b\" 'c'>"),
            "&lt;a &amp; &quot;b&quot; &#x27;c&#x27;&gt;"
        );
    }

    #[test]
    fn esc_leaves_urls_and_non_ascii_alone() {
        assert_eq!(
            esc("https://repo.slopkit.dev/agents/devops@latest"),
            "https://repo.slopkit.dev/agents/devops@latest"
        );
        assert_eq!(esc("café — naïve"), "café — naïve");
    }

    #[test]
    fn the_marks_and_the_tokens_share_one_pair_of_brand_hexes() {
        assert_eq!(RIG_PRIMARY, "#84cc16");
        assert_eq!(RIG_SECONDARY, "#4d7c0f");
        assert!(CHROME_CSS.contains("\n  --rig-primary: #84cc16;\n"));
        assert!(CHROME_CSS.contains("\n  --rig-secondary: #4d7c0f;\n"));
        // Both artworks take their gradient stops from the same literals.
        assert!(MARK_RIG.contains(RIG_PRIMARY));
        assert!(MARK_RIG.contains(RIG_SECONDARY));
        assert!(MARK_SLOPKIT.contains(RIG_PRIMARY));
        assert!(MARK_SLOPKIT.contains(RIG_SECONDARY));
    }

    #[test]
    fn style_block_puts_the_tokens_and_reset_before_the_page_rules() {
        let page = "\n.hero { margin: 0; }";
        let css = style_block(page);
        assert!(css.starts_with("\n:root {\n"));
        assert!(css.contains("html, body { margin: 0; min-height: 100vh; }"));
        assert!(css.ends_with(page));
        assert!(css.find("html, body {").unwrap() < css.find(".hero {").unwrap());
    }
}

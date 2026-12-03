//! The chrome both Rust page families share.
//!
//! `rig-runtime` renders the hosted session pages; `rig-cli` renders the artifact
//! cards and the repo home page. Both used to carry their own copy of this text,
//! and the copies drifted: the same `'` was `&#x27;` on a session page and
//! `&#39;` on a card, and a brand edit was two edits in two crates with nothing
//! failing when one was missed. Every piece below therefore has exactly one
//! definition and both families call it.
//!
//! The document head and the site header are here too, so a change to the head
//! skeleton, the fonts, a brand mark, or a nav item is one edit. The runtime and
//! the cards differ in what they *pass in*, not in what they emit: the runtime
//! advertises its `SLOPKIT_UI_BASE` three extra ways and fills a mobile-menu slot,
//! a card points at the published UI root and links its brand home.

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

/// Where a page loads its `@slopkit/*` stylesheet and modules from.
///
/// The base is a value, never an environment read, so the shared head cannot
/// grow a hardcoded root or a runtime global: the runtime passes `kit_base()`
/// and a card passes the published UI root.
///
/// A runtime page also advertises that base in three more places — the
/// `data-kit-base` attribute, the `slopkit-ui-base` meta, and
/// `globalThis.__SLOPKIT_UI_BASE__` — which is why they travel as a variant of
/// the base instead of a flag beside it. A flag could be set on a card, and the
/// published cards must stay free of all three.
pub enum UiBase<'a> {
    /// A published card: the stylesheet href and the import-map prefix, nothing
    /// else.
    Static(&'a str),
    /// A runtime page: the same base, plus the kit's three hooks.
    Kit(&'a str),
}

impl<'a> UiBase<'a> {
    fn root(&self) -> &'a str {
        match self {
            UiBase::Static(base) | UiBase::Kit(base) => base,
        }
    }
}

/// One document head.
///
/// The builder owns the skeleton, the font links, and the encoding of the base.
/// It stops at `</head>`: the two families' bodies differ (the session page puts
/// a class on `<body>`, a card wraps it in `page-shell` and adds a module
/// script), so the body stays with the page.
pub struct Head<'a> {
    /// The page title, raw. The builder escapes it, so a session or agent name
    /// carrying `'` or `<` is escaped once rather than twice.
    pub title: &'a str,
    /// The UI root this page's stylesheet and modules come from.
    pub base: UiBase<'a>,
    /// The page's own rules, emitted after the shared tokens and reset.
    pub page_css: &'a str,
    /// The `@slopkit/*` import-map entries in markup order. Keys and values are
    /// encoded here; the order is part of the markup, so this is a slice and not
    /// a map.
    pub modules: &'a [(&'a str, &'a str)],
}

/// The title, the base, the fonts, and the import map of one page.
pub fn document_head(head: Head<'_>) -> String {
    let base = head.base.root();
    let base_attr = esc(base);
    // `UiBase` decides all three hooks at once, from the one base they carry.
    let (base_kit_attr, base_kit_meta, base_kit_script) = match &head.base {
        UiBase::Kit(base) => (
            format!(" data-kit-base=\"{}\"", esc(base)),
            format!(
                "  <meta name=\"slopkit-ui-base\" content=\"{}\" />\n",
                esc(base)
            ),
            format!(
                "  <script>globalThis.__SLOPKIT_UI_BASE__ = {};</script>\n",
                script_json(base)
            ),
        ),
        UiBase::Static(_) => (String::new(), String::new(), String::new()),
    };
    // The three hook placeholders sit at the start of their lines and carry
    // their own trailing newline, so a card head and a runtime head differ by
    // exactly those lines and by nothing else.
    let modules = head
        .modules
        .iter()
        .map(|(key, value)| format!("{}:{}", script_json(key), script_json(value)))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r##"<!DOCTYPE html>
<html lang="en" data-vk-theme="dark"{base_kit_attr}>
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
{base_kit_meta}  <title>{title}</title>
  <link rel="preconnect" href="https://fonts.googleapis.com" />
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
  <link href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:opsz,wght@12..96,400..800&family=Geist+Mono:wght@400..600&display=swap" rel="stylesheet" />
  <link rel="stylesheet" href="{base_attr}slopkit-ui.css" />
{base_kit_script}  <script type="importmap">{{"imports":{{{modules}}}}}</script>
  <style>{css}</style>
</head>"##,
        title = esc(head.title),
        css = style_block(head.page_css),
    )
}

/// A nav item the site bar can mark as the page you are on.
///
/// Only the session list is a nav item. A session's own page marks nothing — the
/// page you are on is not a destination in the bar — so its caller passes `None`
/// instead of a name that happens to match no item and is silently ignored.
#[derive(Clone, Copy)]
pub enum NavItem {
    /// The session list at `/`.
    Sessions,
}

/// One site header.
///
/// The two families do not render the same shape, so the shape is the value
/// rather than a handful of booleans: the runtime's bar is a `vk-navbar` whose
/// brand fills the `brand` slot and whose nav links and mobile menu follow it,
/// while a published card is a plain `header` whose brand carries a tagline and
/// links home. Everything inside the element — the mark, the brand name, the
/// tagline, the nav items, the slot — is emitted here, so a nav or brand edit is
/// one edit.
pub enum Header<'a> {
    /// The runtime's sticky bar. `current` is the nav item this page is, if any,
    /// so the bar can mark it; `slots` is the markup the page adds to the mobile
    /// menu (the session page puts its tabs and Stop there so a phone shows one
    /// hamburger instead of two).
    SiteBar {
        current: Option<NavItem>,
        slots: &'a str,
    },
    /// A published page's header — an artifact card or the repo home: the
    /// tagline under the name, and the link home when the page is not the home
    /// page itself.
    Card {
        tagline: &'a str,
        home: Option<&'a str>,
    },
}

impl Header<'_> {
    pub fn render(&self) -> String {
        match self {
            Header::SiteBar { current, slots } => {
                let current = if matches!(current, Some(NavItem::Sessions)) {
                    " aria-current=\"page\""
                } else {
                    ""
                };
                format!(
                    r##"<vk-navbar sticky brand-href="/">
    <span slot="brand" class="brand-slot">
      {mark}
      Rig
    </span>
    <a class="nav-link" href="/"{current}>Sessions</a>
    <button type="button" class="nav-link" data-open-settings>Settings</button>
    {slots}
  </vk-navbar>"##,
                    mark = MARK_RIG,
                )
            }
            Header::Card { tagline, home } => {
                let brand = format!(
                    "{mark}\n      <div class=\"brand-text\">\n        <h1 class=\"logo-text\">SlopKit</h1>\n        <p class=\"logo-tagline\">{tagline}</p>\n      </div>",
                    mark = MARK_SLOPKIT,
                    tagline = esc(tagline),
                );
                match home {
                    Some(href) => format!(
                        "<header class=\"site-header\"><a class=\"brand\" href=\"{}\">{brand}</a></header>",
                        esc(href)
                    ),
                    None => format!(
                        "<header class=\"site-header\"><div class=\"brand\">{brand}</div></header>"
                    ),
                }
            }
        }
    }
}

/// One JSON string for an inline `<script>`, quotes and backslashes included.
///
/// `<` is written as `\u003c` because a `<script>` element's content ends at
/// `</script>`: a base arrives from a config knob, so the value that reaches this
/// encoder is the last gate before the document. A plain URL comes out byte for
/// byte unchanged.
pub fn script_json(value: &str) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace('<', "\\u003c")
}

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
            esc("https://repo.slopkit.dev/agents/devops/tags/latest"),
            "https://repo.slopkit.dev/agents/devops/tags/latest"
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

    const KIT_BASE: &str = "https://ui.slopkit.dev/";

    fn kit_head(title: &str) -> String {
        document_head(Head {
            title,
            base: UiBase::Kit(KIT_BASE),
            page_css: "\n.hero { margin: 0; }",
            modules: &[
                ("@slopkit/", KIT_BASE),
                ("@slopkit/chat", "https://ui.slopkit.dev/chat/elements.js"),
                (
                    "@slopkit/chat/transport",
                    "https://ui.slopkit.dev/chat/transport.js",
                ),
            ],
        })
    }

    fn card_head(title: &str) -> String {
        document_head(Head {
            title,
            base: UiBase::Static(KIT_BASE),
            page_css: "\n.hero { margin: 0; }",
            modules: &[("@slopkit/", KIT_BASE)],
        })
    }

    /// The import map a head carries, parsed the way the browser parses it.
    fn import_map(head: &str) -> serde_json::Value {
        const OPEN: &str = "<script type=\"importmap\">";
        let start = head.find(OPEN).expect("import map") + OPEN.len();
        let end = head[start..].find("</script>").expect("import map end") + start;
        serde_json::from_str(&head[start..end]).expect("import map is JSON")
    }

    #[test]
    fn a_runtime_head_advertises_its_base_three_ways_and_keeps_all_three_modules() {
        let head = kit_head("Sessions");
        assert!(head.starts_with("<!DOCTYPE html>\n<html lang=\"en\" data-vk-theme=\"dark\""));
        assert!(head.contains(&format!("data-kit-base=\"{KIT_BASE}\"")));
        assert!(head.contains(&format!(
            "<meta name=\"slopkit-ui-base\" content=\"{KIT_BASE}\" />"
        )));
        assert!(head.contains(&format!("globalThis.__SLOPKIT_UI_BASE__ = \"{KIT_BASE}\";")));
        assert!(head.contains(&format!(
            "<link rel=\"stylesheet\" href=\"{KIT_BASE}slopkit-ui.css\" />"
        )));
        // Order is markup: the three entries are nested prefixes and the browser
        // resolves the longest match first.
        assert!(head.contains(&format!(
            "<script type=\"importmap\">{{\"imports\":{{\"@slopkit/\":\"{KIT_BASE}\",\"@slopkit/chat\":\"{KIT_BASE}chat/elements.js\",\"@slopkit/chat/transport\":\"{KIT_BASE}chat/transport.js\"}}}}</script>"
        )));
        assert!(head.ends_with("</head>"));
    }

    /// The runtime head, pinned. The style body is replaced by `<CSS>` so the
    /// fixture stays about the head's skeleton — the tokens have their own test.
    /// Anything else changing here (a font link, a hook's position, the map's
    /// order) fails this test rather than only showing up in a browser.
    #[test]
    fn the_runtime_head_is_pinned_byte_for_byte() {
        let head = kit_head("t").replace(CHROME_CSS, "<CSS>");
        assert_eq!(head, KIT_HEAD);
    }

    /// The card head, pinned the same way. Its whole point is what it does *not*
    /// carry: no `data-kit-base`, no meta, no global, one entry.
    #[test]
    fn the_card_head_is_pinned_byte_for_byte() {
        let head = card_head("t").replace(CHROME_CSS, "<CSS>");
        assert_eq!(head, CARD_HEAD);
    }

    const KIT_HEAD: &str = r##"<!DOCTYPE html>
<html lang="en" data-vk-theme="dark" data-kit-base="https://ui.slopkit.dev/">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="slopkit-ui-base" content="https://ui.slopkit.dev/" />
  <title>t</title>
  <link rel="preconnect" href="https://fonts.googleapis.com" />
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
  <link href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:opsz,wght@12..96,400..800&family=Geist+Mono:wght@400..600&display=swap" rel="stylesheet" />
  <link rel="stylesheet" href="https://ui.slopkit.dev/slopkit-ui.css" />
  <script>globalThis.__SLOPKIT_UI_BASE__ = "https://ui.slopkit.dev/";</script>
  <script type="importmap">{"imports":{"@slopkit/":"https://ui.slopkit.dev/","@slopkit/chat":"https://ui.slopkit.dev/chat/elements.js","@slopkit/chat/transport":"https://ui.slopkit.dev/chat/transport.js"}}</script>
  <style><CSS>
.hero { margin: 0; }</style>
</head>"##;

    const CARD_HEAD: &str = r##"<!DOCTYPE html>
<html lang="en" data-vk-theme="dark">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>t</title>
  <link rel="preconnect" href="https://fonts.googleapis.com" />
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
  <link href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:opsz,wght@12..96,400..800&family=Geist+Mono:wght@400..600&display=swap" rel="stylesheet" />
  <link rel="stylesheet" href="https://ui.slopkit.dev/slopkit-ui.css" />
  <script type="importmap">{"imports":{"@slopkit/":"https://ui.slopkit.dev/"}}</script>
  <style><CSS>
.hero { margin: 0; }</style>
</head>"##;

    #[test]
    fn a_card_head_carries_no_kit_hooks() {
        // A published card is not a runtime page: no attribute, no meta, no
        // global, and one entry. `UiBase` is what keeps them apart.
        let head = card_head("devops · SlopKit Rig");
        assert!(head.starts_with("<!DOCTYPE html>\n<html lang=\"en\" data-vk-theme=\"dark\">"));
        assert!(!head.contains("data-kit-base"));
        assert!(!head.contains("slopkit-ui-base"));
        assert!(!head.contains("__SLOPKIT_UI_BASE__"));
        assert!(head.contains(&format!(
            "<script type=\"importmap\">{{\"imports\":{{\"@slopkit/\":\"{KIT_BASE}\"}}}}</script>"
        )));
        assert_eq!(import_map(&head)["imports"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn the_head_escapes_the_title_once() {
        // Callers pass the raw name. A caller that escapes first renders
        // `&amp;#x27;`, so this is the one place the boundary can be crossed.
        let head = card_head("renée's <agent>");
        assert!(head.contains("<title>renée&#x27;s &lt;agent&gt;</title>"));
        assert!(!head.contains("&amp;#x27;"));
        assert!(!head.contains("&amp;lt;"));
    }

    #[test]
    fn a_base_with_a_quote_still_yields_a_parseable_import_map() {
        // `kit_base_from` accepts any `https://` prefix, so the base reaches the
        // map as an arbitrary string. Encoding each entry is what keeps a quote
        // from closing the JSON string.
        let hostile = "https://ui.example/\"><meta http-equiv=\"refresh\" ";
        let head = document_head(Head {
            title: "t",
            base: UiBase::Kit(hostile),
            page_css: "",
            modules: &[
                ("@slopkit/", hostile),
                ("@slopkit/chat", "https://ui.example/chat/elements.js"),
            ],
        });
        let map = import_map(&head);
        assert_eq!(map["imports"]["@slopkit/"], hostile);
        // The attribute and the meta stay HTML-escaped, as they always were.
        assert!(head.contains("data-kit-base=\"https://ui.example/&quot;&gt;&lt;meta"));
        // A `<` inside a script cannot start a tag, so `</script>` in the base
        // cannot close the map either.
        assert!(!head.contains("</script><script>"));
    }

    #[test]
    fn a_site_bar_keeps_its_links_and_adds_the_pages_slots() {
        let bar = Header::SiteBar {
            current: Some(NavItem::Sessions),
            slots: "<p class=\"tabs\">tabs</p>",
        }
        .render();
        assert!(bar.starts_with("<vk-navbar sticky brand-href=\"/\">"));
        assert!(bar.contains(MARK_RIG));
        assert!(bar.contains("Sessions</a>"));
        // The current page is marked; the session detail passes a name that
        // matches no nav item and so marks nothing.
        assert!(bar.contains("<a class=\"nav-link\" href=\"/\" aria-current=\"page\">Sessions</a>"));
        assert!(bar.contains(
            "<button type=\"button\" class=\"nav-link\" data-open-settings>Settings</button>"
        ));
        assert!(bar.contains("<p class=\"tabs\">tabs</p>"));
        assert!(bar.ends_with("</vk-navbar>"));
        assert!(!Header::SiteBar {
            current: None,
            slots: "",
        }
        .render()
        .contains("aria-current"));
    }

    #[test]
    fn a_card_header_links_home_and_carries_the_tagline() {
        let linked = Header::Card {
            tagline: "Rig · agent",
            home: Some("../../index.html"),
        }
        .render();
        assert!(linked.starts_with(
            "<header class=\"site-header\"><a class=\"brand\" href=\"../../index.html\">"
        ));
        assert!(linked.contains(MARK_SLOPKIT));
        assert!(linked.contains("<h1 class=\"logo-text\">SlopKit</h1>"));
        assert!(linked.contains("<p class=\"logo-tagline\">Rig · agent</p>"));
        assert!(linked.ends_with("</a></header>"));

        let home = Header::Card {
            tagline: "Rig",
            home: None,
        }
        .render();
        assert!(home.starts_with("<header class=\"site-header\"><div class=\"brand\">"));
        assert!(!home.contains("href="));
    }

    #[test]
    fn a_card_header_escapes_its_tagline_and_home() {
        let header = Header::Card {
            tagline: "it's <rig>",
            home: Some("/a?b=\"c\""),
        }
        .render();
        assert!(header.contains("it&#x27;s &lt;rig&gt;"));
        assert!(header.contains("href=\"/a?b=&quot;c&quot;\""));
    }
}

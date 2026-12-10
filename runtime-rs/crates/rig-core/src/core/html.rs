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

/// The Rig accent as the brand registry declares it. The UI theme derives an
/// accessible shade per colour scheme from it, so CSS reads `--vk-color-primary`;
/// this value is for artwork that cannot read a variable (a card's monogram).
pub const RIG_PRIMARY: &str = "#84cc16";

/// The deep brand colour the card monogram's gradient ends on.
pub const RIG_SECONDARY: &str = "#4d7c0f";

/// `slopkit/site` `packages/brand/src/styles/base.css`, vendored verbatim: the
/// page frame (`--sk-*` tokens, `.sk-page`, `.sk-button`) every SlopKit site
/// shares. A runtime page carries it; a published card does not.
pub const BRAND_BASE_CSS: &str = include_str!("brand/base.css");

/// `slopkit/site` `packages/brand/src/styles/chrome.css`, vendored verbatim: the
/// shared header, product menu and footer. Re-copy it when the brand changes; do
/// not edit it here, or the runtime's header drifts from rig.slopkit.dev.
pub const BRAND_CHROME_CSS: &str = include_str!("brand/chrome.css");

/// The `:root` aliases plus the reset every rig page starts from.
///
/// Colours, fonts and corners come from the `rig` UI theme the head links
/// (`themes/rig.css`), which follows the visitor's colour scheme. The names here
/// are the ones both page families' rules were written against, pointed at that
/// theme, so a page rule never carries a hex that only works in one scheme. The
/// terminal colours are the exception: the site draws its terminals dark in
/// both schemes, and so does a session's process log.
pub const CHROME_CSS: &str = r#"
:root {
  --rig-primary: var(--vk-color-primary);
  --rig-secondary: var(--vk-color-accent);
  --page-bg: var(--vk-color-surface-alt);
  --surface: var(--vk-color-surface);
  --surface-sunken: var(--vk-color-surface-sunken);
  --surface-border: var(--vk-color-border);
  --surface-divider: var(--vk-color-border);
  --text: var(--vk-color-text);
  --text-2: var(--vk-color-text-secondary);
  --text-muted: var(--vk-color-text-muted);
  --text-dim: var(--vk-color-text-muted);
  --danger: var(--vk-color-danger);
  --danger-text: var(--vk-color-danger-text);
  --danger-bg: var(--vk-color-danger-light);
  --warn: var(--vk-color-warning-text);
  --warn-bg: var(--vk-color-warning-light);
  --font-display: var(--vk-font-display);
  --font-brand: "Bricolage Grotesque", var(--vk-font-display);
  --font-mono: var(--vk-font-mono);
  --term-bg: #0a0d14;
  --term-bar: #1b202b;
  --term-line: #252a36;
  --term-text: #c4cad4;
  --term-dim: #5c6478;
  --term-accent: #a3e635;
  --ease: cubic-bezier(0.2, 0, 0, 1);
  --vk-navbar-max-width: 72rem;
}
*, *::before, *::after { box-sizing: border-box; }
html, body { margin: 0; min-height: 100vh; }
body {
  font-family: var(--vk-font-family, ui-sans-serif, system-ui, sans-serif);
  font-size: 1rem;
  line-height: 1.6;
  color: var(--text);
  background: var(--page-bg);
  -webkit-font-smoothing: antialiased;
}
::selection { background: color-mix(in srgb, var(--rig-primary) 30%, transparent); }
code, .mono { font-family: var(--font-mono); font-size: 0.88em; }
"#;

/// The card header mark: a 96×96 `SK` monogram. Published cards keep it.
pub const MARK_SLOPKIT: &str = r##"<span class="logo-mark" aria-hidden="true">
  <svg viewBox="0 0 96 96" fill="none" xmlns="http://www.w3.org/2000/svg">
    <rect width="96" height="96" rx="22" fill="url(#brand-grad)"/>
    <text x="48" y="50" text-anchor="middle" dominant-baseline="middle" fill="#fff" font-family="ui-sans-serif, system-ui, sans-serif" font-weight="800" font-size="38" letter-spacing="-0.08em">SK</text>
    <circle cx="32" cy="74" r="3.5" fill="#84cc16"/>
    <circle cx="48" cy="74" r="3.5" fill="#fff" fill-opacity="0.85"/>
    <circle cx="64" cy="74" r="3.5" fill="#a855f7"/>
    <defs>
      <linearGradient id="brand-grad" x1="14" y1="10" x2="82" y2="86" gradientUnits="userSpaceOnUse">
        <stop stop-color="#84cc16"/>
        <stop offset="1" stop-color="#4d7c0f"/>
      </linearGradient>
    </defs>
  </svg>
</span>"##;

/// The SlopKit master mark (`slopkit/site` `mark.ts`): a peach S and a cyan K on
/// an ink tile, the K running off the right edge. 96×96 box, drawn at `size` px.
pub fn slopkit_mark(size: u32) -> String {
    format!(
        r##"<svg class="sk-mark" viewBox="0 0 96 96" width="{size}" height="{size}" fill="none" aria-hidden="true"><defs><clipPath id="sk-mark-clip-{size}"><rect width="96" height="96" rx="22"/></clipPath></defs><g clip-path="url(#sk-mark-clip-{size})"><rect width="96" height="96" fill="#0a0d14"/><path d="{s}" fill="#fdba74"/><path d="{k}" fill="#a5f3fc"/></g><rect x="0.75" y="0.75" width="94.5" height="94.5" rx="21.25" stroke="#2a3140" stroke-width="1.5"/></svg>"##,
        s = MARK_S_PATH,
        k = MARK_K_PATH,
    )
}

const MARK_S_PATH: &str = "M36.8 75.52Q31.2 75.52 27 74.24Q22.8 72.96 20 70.56Q17.2 68.16 15.88 64.76Q14.56 61.36 14.72 57.2L26.72 54.56Q26.88 58.24 28.28 60.52Q29.68 62.8 32.08 63.88Q34.48 64.96 37.44 64.96Q39.84 64.96 41.68 64.36Q43.52 63.76 44.6 62.68Q45.68 61.6 45.68 60.16Q45.68 58.24 44.24 57Q42.8 55.76 40.28 54.88Q37.76 54 34.56 53.12Q31.12 52.16 27.72 51Q24.32 49.84 21.52 48.08Q18.72 46.32 17 43.52Q15.28 40.72 15.28 36.56Q15.28 31.44 17.88 27.84Q20.48 24.24 25.08 22.36Q29.68 20.48 35.6 20.48Q41.84 20.48 46.72 22.6Q51.6 24.72 54.24 28.8Q56.88 32.88 56.32 38.8L44.48 40.72Q44.56 38.32 44 36.48Q43.44 34.64 42.28 33.36Q41.12 32.08 39.36 31.4Q37.6 30.72 35.2 30.72Q32.72 30.72 31.08 31.36Q29.44 32 28.6 33.12Q27.76 34.24 27.76 35.68Q27.76 37.36 29.04 38.48Q30.32 39.6 32.72 40.44Q35.12 41.28 38.4 42.16Q41.84 43.12 45.32 44.28Q48.8 45.44 51.76 47.32Q54.72 49.2 56.52 52.16Q58.32 55.12 58.32 59.68Q58.32 64.96 55.56 68.48Q52.8 72 47.96 73.76Q43.12 75.52 36.8 75.52Z";
const MARK_K_PATH: &str = "M56.48 74.4V21.6H69.44V44.16Q73.28 42.88 76.2 40.52Q79.12 38.16 81.2 35.12Q83.28 32.08 84.64 28.6Q86 25.12 86.72 21.6H101.28Q100.32 26.16 98.52 30.2Q96.72 34.24 94 37.6Q91.28 40.96 87.68 43.56Q84.08 46.16 79.52 47.84V48.48Q84.4 48.08 87.6 49.08Q90.8 50.08 92.8 52Q94.8 53.92 95.96 56.36Q97.12 58.8 97.92 61.28L102.16 74.4H87.76L84.72 62.64Q84 59.76 82.68 57.96Q81.36 56.16 79.28 55.36Q77.2 54.56 74 54.56H69.44V74.4Z";

/// One SlopKit product as the brand registry (`slopkit/site` `registry.ts`)
/// lists it: key, name, tagline, URL, accent, and its glyph's inner SVG.
pub struct Product {
    pub key: &'static str,
    pub name: &'static str,
    pub tagline: &'static str,
    pub url: &'static str,
    pub accent: &'static str,
    glyph: &'static str,
}

/// Every product, in the registry's order: the product menu and the footer list
/// them in this order on every SlopKit site.
pub const PRODUCTS: &[Product] = &[
    Product {
        key: "clown",
        name: "Clown",
        tagline: "Web components for static pages",
        url: "https://clown.slopkit.dev/",
        accent: "#6366f1",
        glyph: r#"<rect x="4" y="5" width="5" height="5" rx="1"/><path d="M17.5 5 20 10h-5z"/><circle cx="12" cy="12.5" r="2" fill="currentColor"/><path d="M5 16.5c2 2.5 4.5 3.5 7 3.5s5-1 7-3.5"/>"#,
    },
    Product {
        key: "roast",
        name: "Roast",
        tagline: "Review comments pinned to live previews",
        url: "https://roast.slopkit.dev/",
        accent: "#ea580c",
        glyph: r#"<path d="M5 21v-7c0-3.5 2.5-5.5 4-8.5.5 1.5 1.5 2.5 3 3 0-2.5 1-4.5 2.5-5.5 1 3 4.5 5.5 4.5 11a7 7 0 0 1-7 7z"/>"#,
    },
    Product {
        key: "pot",
        name: "Pot",
        tagline: "One task, every repo",
        url: "https://pot.slopkit.dev/",
        accent: "#d946ef",
        glyph: r#"<path d="M3 10h18"/><path d="M5 10v4a6 6 0 0 0 6 6h2a6 6 0 0 0 6-6v-4"/><path d="M9 4v3M12 3v4M15 4v3"/>"#,
    },
    Product {
        key: "agency",
        name: "Agency",
        tagline: "Agents that work your merge requests",
        url: "https://agency.slopkit.dev/",
        accent: "#10b981",
        glyph: r#"<path d="M9.5 3h5l-1 4h-3z"/><path d="M10.5 7 6.5 17l5.5 4 5.5-4-4-10"/>"#,
    },
    Product {
        key: "rig",
        name: "Rig",
        tagline: "Build agents from layers",
        url: "https://rig.slopkit.dev/",
        accent: "#84cc16",
        glyph: r#"<path d="M12 3 6 21M12 3l6 18M4 21h16"/><path d="M10 9h4M8 15l10 6M16 15 6 21"/>"#,
    },
    Product {
        key: "analytics",
        name: "Analytics",
        tagline: "Events, commands and metrics in one place",
        url: "https://rat.slopkit.dev/",
        accent: "#f59e0b",
        glyph: r#"<rect x="3" y="13" width="4.5" height="8" rx="1.5"/><rect x="9.75" y="8" width="4.5" height="13" rx="1.5"/><rect x="16.5" y="3" width="4.5" height="18" rx="1.5" fill="currentColor"/>"#,
    },
    Product {
        key: "hurl",
        name: "Hurl",
        tagline: "Deploys from one deploy.nix",
        url: "https://hurl.slopkit.dev/",
        accent: "#0891b2",
        glyph: r#"<path d="M9 9 18 6l3 9-9 3z"/><path d="M3 12h3M4 16h3"/>"#,
    },
    Product {
        key: "skills",
        name: "Skills",
        tagline: "Workflows for coding agents",
        url: "https://skills.slopkit.dev/",
        accent: "#e11d48",
        glyph: r#"<path d="M5 17V5a2 2 0 0 1 2-2h7"/><rect x="9" y="7" width="10" height="14" rx="2"/><path d="M14 11.5l2 2.5-2 2.5-2-2.5z" fill="currentColor"/>"#,
    },
    Product {
        key: "hunt",
        name: "Hunt",
        tagline: "Tests for the product you deployed",
        url: "https://hunt.slopkit.dev/",
        accent: "#eab308",
        glyph: r#"<path d="M4 20 20 4"/><path d="M14 4h6v6"/><path d="M4 17h3v3M7 14h3v3"/>"#,
    },
    Product {
        key: "jetlag",
        name: "Jetlag",
        tagline: "Time travel for deployments",
        url: "https://jetlag.slopkit.dev/",
        accent: "#60a5fa",
        glyph: r#"<path d="M20 13a8 8 0 1 1-8-8"/><path d="M10 3l2 2-2 2"/><path d="M12 9v4l3 2"/>"#,
    },
    Product {
        key: "decoy",
        name: "Decoy",
        tagline: "Stand-ins for third-party APIs",
        url: "https://decoy.slopkit.dev/",
        accent: "#fb7185",
        glyph: r#"<circle cx="9" cy="6.5" r="3"/><path d="M6 7H3.5"/><path d="M8 10.5C5 11 3 13 3 15.5 3 18.5 5.5 20 9 20h6c4 0 6-2.5 6-6.5-2.5 1-5.5.5-8-1.5"/>"#,
    },
    Product {
        key: "stalker",
        name: "Stalker",
        tagline: "Tracing without touching the code",
        url: "https://stalker.slopkit.dev/",
        accent: "#22d3ee",
        glyph: r#"<path d="M2 12c2.5-4.5 6-7 10-7s7.5 2.5 10 7c-2.5 4.5-6 7-10 7s-7.5-2.5-10-7z"/><path d="M15 12a3 3 0 1 1-3-3"/>"#,
    },
    Product {
        key: "cram",
        name: "Cram",
        tagline: "A whole environment in one file",
        url: "https://cram-demo.slopkit.dev/",
        accent: "#a78bfa",
        glyph: r#"<path d="M12 3 16.5 5.5v12L12 20l-4.5-2.5v-12L12 3z"/><path d="M7.5 5.5 12 8l4.5-2.5M12 8v12M9.75 4.25l4.5 2.5"/><path d="M2.5 9 5 12.5 2.5 16M21.5 9 19 12.5l2.5 3.5"/>"#,
    },
];

impl Product {
    /// The product's glyph at `size`: a 24px-grid stroke icon in `currentColor`.
    pub fn glyph(&self, size: &str) -> String {
        format!(
            r#"<svg class="sk-glyph" viewBox="0 0 24 24" width="{size}" height="{size}" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{}</svg>"#,
            self.glyph
        )
    }
}

fn rig_product() -> &'static Product {
    PRODUCTS
        .iter()
        .find(|p| p.key == "rig")
        .expect("rig is in the registry")
}

const GITHUB_ICON: &str = r#"<svg viewBox="0 0 24 24" width="20" height="20" aria-hidden="true"><path fill="currentColor" d="M12 .3a12 12 0 0 0-3.8 23.38c.6.12.83-.26.83-.57L9 21.07c-3.34.72-4.04-1.61-4.04-1.61-.55-1.39-1.33-1.76-1.33-1.76-1.09-.74.08-.73.08-.73 1.2.09 1.84 1.24 1.84 1.24 1.07 1.83 2.8 1.3 3.49 1 .1-.78.42-1.31.76-1.61-2.66-.3-5.47-1.33-5.47-5.93 0-1.31.47-2.38 1.24-3.22-.14-.3-.54-1.52.1-3.18 0 0 1-.32 3.3 1.23a11.5 11.5 0 0 1 6 0c2.28-1.55 3.29-1.23 3.29-1.23.64 1.66.24 2.88.12 3.18a4.65 4.65 0 0 1 1.23 3.22c0 4.61-2.8 5.63-5.48 5.92.42.36.81 1.1.81 2.22l-.01 3.29c0 .31.2.69.82.57A12 12 0 0 0 12 .3"/></svg>"#;

/// Rig's source, as the header and footer link it.
pub const RIG_GITHUB: &str = "https://github.com/slopkit/rig";

/// The shared SlopKit footer (`slopkit/site` `Footer.astro`) as a runtime page
/// draws it: the hub, every product, this runtime's links, and `note` (the
/// runtime's version) on the base line.
pub fn site_footer(note: &str) -> String {
    let rig = rig_product();
    let products: String = PRODUCTS
        .iter()
        .map(|p| {
            format!(
                r#"<li><a href="{url}" style="--sk-item-accent: {accent}"{current}>{glyph}{name}</a></li>"#,
                url = p.url,
                accent = p.accent,
                current = if p.key == "rig" { " aria-current=\"page\"" } else { "" },
                glyph = p.glyph("14"),
                name = p.name,
            )
        })
        .collect();
    format!(
        r##"<footer class="sk-footer">
  <div class="sk-footer__inner">
    <div class="sk-footer__about">
      <a class="sk-footer__brand" href="https://slopkit.dev/">{mark}<span>slopkit</span></a>
      <p>Rig: {tagline}. This page is a Rig runtime.</p>
    </div>
    <nav class="sk-footer__products" aria-label="SlopKit products">
      <h2>Products</h2>
      <ul>{products}</ul>
    </nav>
    <nav class="sk-footer__site" aria-label="Rig links">
      <h2>Rig</h2>
      <ul>
        <li><a href="/">Sessions</a></li>
        <li><a href="{site}docs/">Docs</a></li>
        <li><a href="{site}start/">Get started</a></li>
        <li><a href="{github}">Source</a></li>
      </ul>
    </nav>
  </div>
  <div class="sk-footer__base">
    <p>{note}</p>
    <p>Made by <a href="https://wito.dev/">wito</a>.</p>
  </div>
</footer>"##,
        mark = slopkit_mark(24),
        tagline = rig.tagline.to_lowercase(),
        site = rig.url,
        github = RIG_GITHUB,
        note = esc(note),
    )
}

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
    // A runtime page follows the visitor's colour scheme, as rig.slopkit.dev
    // does. A published card was drawn dark-only and stays pinned to dark.
    let (theme_attr, scheme) = match &head.base {
        UiBase::Kit(_) => (" data-sk-site=\"rig\"", "light dark"),
        UiBase::Static(_) => (" data-vk-theme=\"dark\"", "dark"),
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
<html lang="en"{theme_attr}{base_kit_attr}>
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
{base_kit_meta}  <title>{title}</title>
  <meta name="color-scheme" content="{scheme}" />
  <link rel="stylesheet" href="{base_attr}slopkit-ui.css" />
  <link rel="stylesheet" href="{base_attr}themes/rig.css" />
{base_kit_script}  <script type="importmap">{{"imports":{{{modules}}}}}</script>
  <style>{css}</style>
</head>"##,
        title = esc(head.title),
        css = style_block(head.page_css),
        theme_attr = theme_attr,
        scheme = scheme,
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
                let rig = rig_product();
                let products: String = PRODUCTS
                    .iter()
                    .map(|p| {
                        format!(
                            r#"<li><a class="sk-switcher__item" href="{url}" style="--sk-item-accent: {accent}"{here}>{glyph}<span class="sk-switcher__item-name">{name}</span><span class="sk-switcher__item-tagline">{tagline}</span></a></li>"#,
                            url = p.url,
                            accent = p.accent,
                            here = if p.key == "rig" { " aria-current=\"page\"" } else { "" },
                            glyph = p.glyph("18"),
                            name = p.name,
                            tagline = p.tagline,
                        )
                    })
                    .collect();
                // The page's own menu entries (a session's tabs and Stop) ride in
                // the phone menu only, so a phone shows one menu, not two.
                let extra = if slots.trim().is_empty() {
                    String::new()
                } else {
                    format!("<li class=\"sk-header__more-extra\">{slots}</li>")
                };
                format!(
                    r##"<header class="sk-header">
    <div class="sk-header__inner">
      <div class="sk-switcher" data-sk-switcher>
        <button class="sk-switcher__trigger" type="button" popovertarget="sk-products" aria-label="All SlopKit products">
          {mark}
          <svg class="sk-switcher__chevron" viewBox="0 0 12 12" width="12" height="12" aria-hidden="true"><path d="M3 4.5 6 7.5 9 4.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>
        </button>
        <div id="sk-products" class="sk-switcher__menu" popover>
          <a class="sk-switcher__hub" href="https://slopkit.dev/"><span class="sk-switcher__hub-name">slopkit.dev</span><span class="sk-switcher__hub-note">Every product, one page</span></a>
          <ul class="sk-switcher__list">{products}</ul>
        </div>
      </div>
      <a class="sk-header__home" href="/" aria-label="Rig runtime home">
        <span class="sk-header__org">slopkit</span>
        <span class="sk-header__slash" aria-hidden="true">/</span>
        <span class="sk-header__product">{glyph}rig</span>
      </a>
      <nav class="sk-header__nav" aria-label="Runtime sections">
        <ul>
          <li><a href="/"{current}>Sessions</a></li>
          <li><a href="{site}docs/">Docs</a></li>
          <li><button type="button" class="sk-header__button" data-open-settings>Settings</button></li>
        </ul>
      </nav>
      <a class="sk-header__github" href="{github}" aria-label="Rig on GitHub">{github_icon}</a>
      <details class="sk-header__more">
        <summary aria-label="Menu"><svg viewBox="0 0 20 20" width="20" height="20" aria-hidden="true"><path d="M3 6h14M3 10h14M3 14h14" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg></summary>
        <ul>
          <li><a href="/"{current}>Sessions</a></li>
          <li><a href="{site}docs/">Docs</a></li>
          <li><button type="button" class="sk-header__button" data-open-settings>Settings</button></li>
          <li><a href="{github}">Source on GitHub</a></li>
          {extra}
        </ul>
      </details>
    </div>
  </header>"##,
                    mark = slopkit_mark(28),
                    glyph = rig.glyph("18"),
                    site = rig.url,
                    github = RIG_GITHUB,
                    github_icon = GITHUB_ICON,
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
    fn the_tokens_read_the_theme_and_the_registry_carries_the_accent() {
        assert_eq!(RIG_PRIMARY, "#84cc16");
        assert_eq!(RIG_SECONDARY, "#4d7c0f");
        // Page rules read the theme, which picks a shade per colour scheme.
        assert!(CHROME_CSS.contains("\n  --rig-primary: var(--vk-color-primary);\n"));
        assert!(CHROME_CSS.contains("\n  --page-bg: var(--vk-color-surface-alt);\n"));
        // The registry and the card monogram agree with the brand accent.
        assert_eq!(rig_product().accent, RIG_PRIMARY);
        assert!(MARK_SLOPKIT.contains(RIG_PRIMARY));
        assert!(MARK_SLOPKIT.contains(RIG_SECONDARY));
    }

    #[test]
    fn the_vendored_brand_css_is_the_sites_header_and_footer() {
        assert!(BRAND_CHROME_CSS.contains(".sk-header {"));
        assert!(BRAND_CHROME_CSS.contains(".sk-footer {"));
        assert!(BRAND_BASE_CSS.contains("--sk-header-h: 3.5rem;"));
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
        // A runtime page follows the colour scheme: no forced theme.
        assert!(head.starts_with("<!DOCTYPE html>\n<html lang=\"en\" data-sk-site=\"rig\""));
        assert!(!head.contains("data-vk-theme"));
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
<html lang="en" data-sk-site="rig" data-kit-base="https://ui.slopkit.dev/">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="slopkit-ui-base" content="https://ui.slopkit.dev/" />
  <title>t</title>
  <meta name="color-scheme" content="light dark" />
  <link rel="stylesheet" href="https://ui.slopkit.dev/slopkit-ui.css" />
  <link rel="stylesheet" href="https://ui.slopkit.dev/themes/rig.css" />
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
  <meta name="color-scheme" content="dark" />
  <link rel="stylesheet" href="https://ui.slopkit.dev/slopkit-ui.css" />
  <link rel="stylesheet" href="https://ui.slopkit.dev/themes/rig.css" />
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
    fn a_site_bar_is_the_slopkit_header_with_the_pages_slots() {
        let bar = Header::SiteBar {
            current: Some(NavItem::Sessions),
            slots: "<p class=\"tabs\">tabs</p>",
        }
        .render();
        assert!(bar.starts_with("<header class=\"sk-header\">"));
        // The master mark opens the product menu; the lockup goes home.
        assert!(bar.contains(&slopkit_mark(28)));
        assert!(bar.contains("popovertarget=\"sk-products\""));
        assert_eq!(
            bar.matches("class=\"sk-switcher__item\"").count(),
            PRODUCTS.len()
        );
        assert!(bar.contains("<span class=\"sk-header__org\">slopkit</span>"));
        assert!(bar.contains(&format!("{}rig</span>", rig_product().glyph("18"))));
        // The current page is marked, in the bar and in the phone menu.
        assert_eq!(
            bar.matches("<a href=\"/\" aria-current=\"page\">Sessions</a>")
                .count(),
            2
        );
        assert!(bar.contains("data-open-settings>Settings</button>"));
        assert!(bar.contains("<li class=\"sk-header__more-extra\"><p class=\"tabs\">tabs</p></li>"));
        assert!(bar.ends_with("</header>"));
        let plain = Header::SiteBar {
            current: None,
            slots: "",
        }
        .render();
        assert!(!plain.contains("<a href=\"/\" aria-current"));
        assert!(!plain.contains("sk-header__more-extra"));
    }

    #[test]
    fn the_footer_lists_every_product_and_the_note() {
        let footer = site_footer("rig-runtime 0.5.11");
        assert!(footer.starts_with("<footer class=\"sk-footer\">"));
        assert_eq!(footer.matches("--sk-item-accent").count(), PRODUCTS.len());
        assert!(footer.contains("<p>rig-runtime 0.5.11</p>"));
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

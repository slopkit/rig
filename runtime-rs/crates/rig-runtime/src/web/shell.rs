//! What every page emits: the document skeleton, both style blocks, the document
//! head, the site bar, the settings dialog, the shared page script, and the Stop
//! form. A page module composes these; it does not restate them.

use rig_core::core::html::{self, esc};

use super::kit_base;

/// The head every runtime page shares. The skeleton, the fonts, and the base's
/// encoding live in `rig_core::core::html`; this maps the runtime's inputs onto
/// them, and the three kit hooks ride with the base so they cannot disagree.
pub(super) fn document_head(title: &str, extra_css: &str) -> String {
    document_head_from(&kit_base(), title, extra_css)
}

/// The base is an argument because `SLOPKIT_UI_BASE` is process-wide state: a test
/// has to be able to hand the head a value the environment cannot.
pub(super) fn document_head_from(base: &str, title: &str, extra_css: &str) -> String {
    let chat = format!("{base}chat/elements.js");
    let transport = format!("{base}chat/transport.js");
    // Tokens and reset arrive from the shared module; this family's rules follow
    // them, and a detail page's extra CSS follows those.
    let page_css = format!("{CSS}{extra_css}");
    html::document_head(html::Head {
        title,
        base: html::UiBase::Kit(base),
        page_css: &page_css,
        modules: &[
            ("@slopkit/", base),
            ("@slopkit/chat", &chat),
            ("@slopkit/chat/transport", &transport),
        ],
    })
}

/// One page's inputs for [`page_document`].
pub(super) struct Page<'a> {
    /// The `<title>`, raw. [`page_document`] hands it to the shared head, which
    /// escapes it once.
    pub title: &'a str,
    /// This page's own rules, emitted after the shared tokens and reset.
    pub css: &'a str,
    /// The `<body>` class, emitted into the attribute unescaped. It is
    /// `'static` on purpose: only a page-module literal belongs here, never a
    /// session name or anything else a request supplies.
    pub body_class: &'static str,
    /// The site bar, already rendered by [`site_navbar`]: that is where a page
    /// decides what the mobile menu carries.
    pub navbar: String,
    /// Everything between the site bar and the settings dialog.
    pub body: String,
    /// The `rig-runtime-token` state the settings dialog renders from.
    pub token_state: &'a str,
    /// The page's scripts, already rendered: [`page_scripts`], plus whatever a
    /// page needs after it.
    pub scripts: String,
}

/// The document every runtime page emits: the shared head, the site bar, the
/// page's own body, the settings dialog, and the page scripts.
///
/// The skeleton is here once. A page therefore supplies what differs and nothing
/// else, and a fifth page cannot invent a second one — as the agent page did,
/// nesting a whole document inside its `<head>`.
pub(super) fn page_document(page: Page<'_>) -> String {
    let body_class = if page.body_class.is_empty() {
        String::new()
    } else {
        format!(" class=\"{}\"", page.body_class)
    };
    format!(
        r##"{head}
<body{body_class}>
  {navbar}
{body}
  {settings}
  {scripts}
</body>
</html>
"##,
        head = document_head(page.title, page.css),
        navbar = page.navbar,
        body = page.body,
        settings = settings_panel(page.token_state),
        scripts = page.scripts,
    )
}

/// The site bar. `extra` joins the mobile menu only: the session page puts its
/// tabs and Stop there, so a phone shows one hamburger instead of two.
pub(super) fn site_navbar(current: Option<html::NavItem>, extra: &str) -> String {
    html::Header::SiteBar {
        current,
        slots: extra,
    }
    .render()
}

pub(super) fn settings_panel(token_state: &str) -> String {
    let status = match token_state {
        "valid" => "Token saved.",
        "invalid" => "Token is invalid.",
        _ => "Enter an API token to start and stop agents.",
    };
    let open = if token_state == "invalid" {
        " open"
    } else {
        ""
    };
    format!(
        r##"<vk-modal id="settings"{open}>
    <span slot="title">Settings</span>
    <p class="token-status">{status}</p>
    <form class="token-form" method="post" action="/settings/token">
      <label for="api-token">API token
        <input id="api-token" type="password" name="token" autocomplete="off" />
      </label>
      <vk-button type="submit" variant="primary">Save</vk-button>
    </form>
  </vk-modal>"##,
        status = esc(status),
    )
}

pub(super) fn stop_form(name: &str) -> String {
    format!(
        r##"<form class="stop-form" method="post" action="/sessions/{name}/stop">
      <button type="submit" class="stop-btn">Stop</button>
    </form>"##,
        name = rig_core::core::url::encode_path_segment(name),
    )
}

pub(super) fn page_scripts(extra: &str) -> String {
    format!(
        r##"<script type="module">import '@slopkit/vk-all.js';</script>
  <script>
    const settings = document.getElementById("settings");
    document.querySelectorAll("[data-open-settings]").forEach((btn) => {{
      btn.addEventListener("click", () => settings?.show());
    }});
    const connectDialog = document.getElementById("connect-editor-dialog");
    document.querySelectorAll("[data-open-connect-editor]").forEach((btn) => {{
      btn.addEventListener("click", () => connectDialog?.showModal());
    }});
    document.querySelectorAll("[data-close-connect-editor]").forEach((btn) => {{
      btn.addEventListener("click", () => connectDialog?.close());
    }});
    if (connectDialog) {{
      connectDialog.addEventListener("click", (event) => {{
        if (event.target === connectDialog) connectDialog.close();
      }});
    }}
    document.querySelectorAll("form.stop-form").forEach((form) => {{
      form.addEventListener("submit", (event) => {{
        if (!window.confirm("Stop this session?")) event.preventDefault();
      }});
    }});
    // On a phone the session tabs and Stop live in the site bar's menu. Close
    // that menu once a choice is made; the bar owns its own open state.
    const navbar = document.querySelector("vk-navbar");
    if (navbar) {{
      navbar.addEventListener("click", (event) => {{
        if (event.target.closest(".nav-session-actions [data-tab], .nav-session-actions .stop-btn")) {{
          navbar.removeAttribute("mobile-open");
        }}
      }});
    }}
    // A catalog avatar URL can be stale (the operator's mycroft.png is a 404).
    // Fall back to the generated mark exactly once. A capture listener also
    // covers rows the summary poll replaces after this script runs.
    const swapAvatar = (img) => {{
      if (!(img instanceof HTMLImageElement)) return;
      if (!img.matches("img.avatar[data-avatar-fallback]")) return;
      const fallback = img.getAttribute("data-avatar-fallback");
      if (!fallback || img.dataset.fallbackApplied) return;
      img.dataset.fallbackApplied = "1";
      img.src = fallback;
    }};
    document.addEventListener("error", (event) => swapAvatar(event.target), true);
    document.querySelectorAll("img.avatar[data-avatar-fallback]").forEach((img) => {{
      if (img.complete && img.naturalWidth === 0) swapAvatar(img);
    }});
    {extra}
  </script>"##,
        extra = extra
    )
}

pub(super) const CSS: &str = r##"a { color: var(--rig-primary); text-decoration: none; }
a:hover { text-decoration: underline; }
.brand-slot { display: inline-flex; align-items: center; gap: 0.7rem; font-family: var(--font-display); font-weight: 800; letter-spacing: -0.04em; }
.brand-slot svg { width: 2.1rem; height: 2.1rem; display: block; filter: drop-shadow(0 8px 18px color-mix(in srgb, var(--rig-primary) 35%, transparent)); }
.nav-link { appearance: none; font: inherit; background: none; border: 0; color: var(--text-muted); text-decoration: none; font-weight: 600; font-size: 0.92rem; padding: 0.35rem 0.55rem; cursor: pointer; }
.nav-link:hover, .nav-link[aria-current="page"] { color: var(--text); text-decoration: none; }
.nav-link[aria-current="page"] { color: var(--rig-primary); }
.page-shell { width: 100%; max-width: 80rem; margin: 0 auto; padding: 1.5rem 1.5rem 4rem; }
.hero { margin-bottom: 1.25rem; }
.hero-title { margin: 0 0 0.75rem; font-family: var(--font-display); font-size: clamp(1.5rem, 2.2vw + 0.75rem, 2.25rem); font-weight: 700; letter-spacing: -0.03em; line-height: 1.15; }
.hero-lede { margin: 0; max-width: 40rem; font-size: 1.125rem; color: var(--text-muted); }
.hero-row { display: grid; gap: 1.25rem; margin-bottom: 2rem; }
.hero-row .hero { margin-bottom: 0; }
.hero-row .stats-row { margin: 0; }
.stats-row { display: grid; grid-template-columns: repeat(2, 1fr); gap: 1rem; margin: 1.5rem 0 2rem; }
@media (min-width: 768px) { .stats-row { grid-template-columns: repeat(2, minmax(0, 16rem)); } }
@media (min-width: 900px) {
  .hero-row { display: flex; align-items: flex-start; justify-content: space-between; gap: 2rem; }
  .hero-row .hero { min-width: 0; }
  .hero-row .stats-row { flex: none; grid-template-columns: repeat(2, minmax(0, 11rem)); }
}
.catalog-list { display: flex; flex-direction: column; gap: 0.75rem; margin: 0; padding: 0; list-style: none; }
.catalog-row { display: grid; grid-template-columns: auto 1fr; gap: 0.9rem 1.1rem; padding: 1.1rem 1.2rem; border-radius: 1rem; border: 1px solid var(--surface-border); background: var(--surface); color: inherit; }
.catalog-row-body { min-width: 0; }
.catalog-row-body h3 { margin: 0 0 0.25rem; font-family: var(--font-display); font-size: 1.25rem; font-weight: 700; letter-spacing: -0.03em; color: var(--rig-primary); overflow-wrap: anywhere; }
.catalog-row-body h3 a { color: inherit; overflow-wrap: anywhere; }
.catalog-row-body h3 a:hover { text-decoration: underline; }
.image-ref { margin: 0; font-family: "Geist Mono", ui-monospace, monospace; font-size: 0.8rem; color: var(--text-muted); word-break: break-all; }
.catalog-meta { display: flex; flex-wrap: wrap; gap: 0.35rem 0.85rem; margin: 0.55rem 0 0; font-size: 0.8rem; color: var(--text-muted); font-variant-numeric: tabular-nums; }
.catalog-aside { display: flex; flex-direction: column; align-items: flex-end; gap: 0.5rem; }
@media (min-width: 768px) { .catalog-row { grid-template-columns: auto 1fr auto; align-items: center; } }
.stop-form { margin: 0; }
.stop-btn { appearance: none; font: inherit; font-size: 13px; font-weight: 600; padding: 6px 12px; border-radius: 999px; border: 1px solid color-mix(in srgb, #f87171 35%, var(--surface-border)); background: color-mix(in srgb, #f87171 10%, transparent); color: #fca5a5; cursor: pointer; }
.stop-btn:disabled { cursor: not-allowed; opacity: 0.4; }
.logs-btn { appearance: none; display: inline-block; font: inherit; font-size: 13px; font-weight: 600; padding: 6px 12px; border-radius: 999px; border: 1px solid color-mix(in srgb, var(--rig-primary) 35%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 10%, transparent); color: var(--rig-primary); text-decoration: none; cursor: pointer; }
.logs-btn:hover { text-decoration: none; filter: brightness(1.08); }
.aside-actions { display: flex; flex-wrap: wrap; gap: 0.4rem; justify-content: flex-end; }
.start-form { display: grid; gap: 0.75rem; margin: 0 0 1.5rem; padding: 1.1rem 1.2rem; border-radius: 1rem; border: 1px solid var(--surface-border); background: var(--surface); }
.start-form h2 { margin: 0; font-family: var(--font-display); font-size: 1.05rem; font-weight: 700; letter-spacing: -0.03em; }
.start-head { display: flex; align-items: center; justify-content: space-between; gap: 0.75rem; }
.start-hint { margin: 0; font-size: 0.85rem; color: var(--text-muted); }
.link-btn { appearance: none; background: none; border: 0; padding: 0; font: inherit; color: var(--rig-primary); text-decoration: underline; cursor: pointer; }
.start-fields { display: grid; gap: 0.7rem; }
@media (min-width: 768px) { .start-fields { grid-template-columns: minmax(16rem, 22rem) 1fr 1fr; align-items: stretch; } }
.start-form label { display: flex; flex-direction: column; gap: 0.3rem; font-size: 0.8rem; color: var(--text-muted); }
.start-form input, .start-form textarea { font: inherit; padding: 0.5rem 0.7rem; border-radius: 0.65rem; border: 1px solid var(--surface-border); background: #0e1016; color: var(--text); }
.start-form textarea { min-height: 4.5rem; resize: vertical; }
.agent-field { min-width: 0; }
.agent-picker { position: relative; min-height: 4.5rem; }
.agent-picker vk-combobox { display: block; min-height: 4.5rem; }
.agent-picker vk-combobox::part(wrapper) { min-height: 4.5rem; align-items: stretch; padding: 0.35rem 0.35rem 0.35rem 0.55rem; border-radius: 0.65rem; background: #0e1016; }
.agent-picker-face { pointer-events: none; position: absolute; inset: 1px 2.5rem 1px 1px; display: flex; align-items: center; gap: 0.7rem; padding: 0.35rem 0.45rem; border-radius: 0.55rem; }
.agent-picker:has(.agent-picker-face:not(.is-empty)) vk-combobox:not([open])::part(input) { color: transparent; caret-color: transparent; }
.agent-picker-face.is-empty { display: none; }
.agent-picker vk-combobox[open] ~ .agent-picker-face { display: none; }
.agent-picker-copy { display: flex; flex-direction: column; gap: 0.15rem; min-width: 0; }
.agent-picker-name { font-size: 0.95rem; font-weight: 650; color: var(--text); letter-spacing: -0.02em; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.agent-picker-note { font-size: 0.72rem; color: var(--text-muted); }
.agent-picker-note[hidden] { display: none; }
.start-btn { appearance: none; font: inherit; font-size: 13px; font-weight: 600; padding: 6px 12px; border-radius: 999px; border: 1px solid color-mix(in srgb, var(--rig-primary) 35%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 10%, transparent); color: var(--rig-primary); cursor: pointer; }
.start-btn:disabled { cursor: not-allowed; opacity: 0.4; }
.start-error { margin: 0.15rem 0 0; font-size: 0.8rem; color: #fca5a5; }
.start-error[hidden] { display: none; }
.token-status { margin: 0 0 0.75rem; font-size: 0.9rem; color: var(--text-muted); }
.token-form { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 0.6rem 0.75rem; margin: 0; }
.token-form label { display: flex; flex-direction: column; gap: 0.3rem; font-size: 0.8rem; color: var(--text-muted); min-width: min(100%, 18rem); flex: 1; }
.token-form input { font: inherit; padding: 0.5rem 0.7rem; border-radius: 0.65rem; border: 1px solid var(--surface-border); background: #0e1016; color: var(--text); }
.avatar { width: 3.5rem; height: 3.5rem; border-radius: 0.9rem; object-fit: cover; border: 1px solid var(--surface-border); background: #0e1016; flex-shrink: 0; }
.avatar-sm { width: 1.75rem; height: 1.75rem; border-radius: 0.45rem; }
.chip { display: inline-flex; align-items: center; padding: 6px 10px; border-radius: 999px; border: 1px solid color-mix(in srgb, var(--rig-primary) 22%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 6%, transparent); font-size: 13px; font-weight: 600; color: var(--rig-primary); }
.chip-creating { border-color: color-mix(in srgb, #fbbf24 40%, var(--surface-border)); background: color-mix(in srgb, #fbbf24 10%, transparent); color: #fbbf24; }
.chip-failed { border-color: color-mix(in srgb, #f87171 35%, var(--surface-border)); background: color-mix(in srgb, #f87171 10%, transparent); color: #fca5a5; }
.chip-muted { border-color: var(--surface-border); background: transparent; color: var(--text-muted); }
.session-error { flex-basis: 100%; margin: 0.35rem 0 0; padding: 0.45rem 0.6rem; border-radius: 0.5rem; border: 1px solid color-mix(in srgb, #f87171 35%, var(--surface-border)); background: color-mix(in srgb, #f87171 10%, transparent); color: #fca5a5; font-family: "Geist Mono", ui-monospace, monospace; font-size: 0.78rem; white-space: pre-wrap; word-break: break-word; }
.session-error-inline { margin: 0.45rem 0 0; font-size: 0.8rem; color: #fca5a5; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; word-break: break-word; }
.empty { margin: 0; padding: 1.5rem 1.2rem; border-radius: 1rem; border: 1px dashed var(--surface-border); color: var(--text-muted); }
.site-footer { margin-top: 3rem; padding-top: 1.5rem; border-top: 1px solid var(--surface-divider); color: var(--text-muted); font-size: 0.875rem; }
@media (max-width: 767px) {
  .page-shell { padding: 1.1rem 0.9rem 3rem; }
  .catalog-aside { grid-column: 1 / -1; align-items: flex-start; }
  .aside-actions { justify-content: flex-start; }
  .logs-btn, .stop-btn, .start-btn { min-height: 2rem; display: inline-flex; align-items: center; justify-content: center; }
}
"##;

pub(super) const DETAIL_CSS: &str = r##"
html { height: 100%; min-height: 0; }
body.session-page { display: flex; flex-direction: column; height: 100vh; height: 100dvh; min-height: 0; overflow: hidden; background: var(--page-bg); }
.agent-page { background: var(--page-bg); }
.agent-card { max-width: 46rem; margin: 2rem auto; padding: 0 1rem; display: flex; flex-direction: column; gap: 0.75rem; }
.agent-card-head { display: flex; align-items: center; gap: 0.75rem; }
.agent-card-head h1 { margin: 0; font-size: 1.5rem; }
.agent-card-desc { margin: 0; color: var(--text); }
.agent-card-note { margin: 0; color: var(--text-muted); font-size: 0.9rem; }
.agent-card-list { margin: 0; padding-left: 1.1rem; color: var(--text-muted); }
.agent-card-section h2 { margin: 0 0 0.3rem; font-size: 1rem; }
.agent-card .connect-editor { margin: 0; }
.connect-editor { margin: 0.45rem 1rem; border: 1px solid var(--surface-border); border-radius: 0.65rem; padding: 0.5rem 0.75rem; background: var(--surface); }
.connect-editor summary { cursor: pointer; font-weight: 600; }
.connect-editor-body { display: flex; flex-direction: column; gap: 0.5rem; padding-top: 0.5rem; }
.connect-editor-body p { margin: 0; color: var(--text-muted); }
.connect-editor-body pre { margin: 0; padding: 0.5rem; border-radius: 0.5rem; background: #0e1016; overflow-x: auto; }
.connect-editor-modal { position: fixed; inset: 0; margin: auto; width: min(34rem, calc(100% - 2rem)); max-height: calc(100vh - 4rem); overflow: auto; padding: 0; border: 1px solid var(--surface-border); border-radius: 1rem; background: var(--surface); color: var(--text); }
.connect-editor-modal::backdrop { background: rgba(0, 0, 0, 0.65); }
.connect-editor-modal .connect-editor-body { padding: 1rem 1.1rem; }
.connect-editor-head { display: flex; align-items: center; justify-content: space-between; gap: 1rem; }
.connect-editor-head h2 { margin: 0; font-family: var(--font-display); font-size: 1.1rem; }
.connect-editor-open { white-space: nowrap; }
.session-nav { display: grid; grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr); align-items: center; gap: 0.5rem; padding: 0.45rem 1rem; border-bottom: 1px solid var(--surface-border); background: var(--surface); }
.session-nav-center { grid-column: 2; display: flex; align-items: center; justify-content: center; gap: 0.5rem; min-width: 0; }
.session-nav-actions { grid-column: 3; justify-self: end; display: flex; align-items: center; gap: 0.4rem; }
.session-id { margin: 0; font-family: var(--font-display); font-size: 0.95rem; font-weight: 700; letter-spacing: -0.03em; overflow-wrap: anywhere; min-width: 0; text-align: center; }
/* The session tabs and Stop join the site bar's phone menu; above the site
   bar breakpoint they sit inline in the header instead. */
.nav-session-actions { display: none; }
.nav-tab[aria-selected="true"] { color: var(--rig-primary); }
@media (max-width: 768px) {
  .nav-session-actions { display: flex; flex-direction: column; gap: 0.15rem; margin-top: 0.35rem; padding-top: 0.5rem; border-top: 1px solid var(--surface-border); }
  .nav-session-actions .nav-tabs { flex-direction: column; gap: 0.15rem; }
  .nav-session-actions .nav-tab { text-align: left; }
  .nav-session-actions .stop-form { margin: 0.35rem 0 0; }
  .nav-session-actions .stop-btn { width: 100%; }
  .session-nav-actions { display: none; }
}
.tabs { display: flex; gap: 0.35rem; }
.tab-btn { appearance: none; font: inherit; font-size: 0.8rem; font-weight: 600; padding: 0.28rem 0.7rem; border-radius: 999px; cursor: pointer; border: 1px solid var(--surface-border); background: transparent; color: var(--text-muted); }
.tab-btn[aria-selected="true"] { border-color: color-mix(in srgb, var(--rig-primary) 40%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 12%, transparent); color: var(--rig-primary); }
.session-page .session-error { margin: 0.45rem 1rem; }
.session-stage { flex: 1; min-height: 0; position: relative; }
.log-pane { display: none; margin: 0; padding: 0.75rem 1rem; position: absolute; inset: 0; overflow: auto; border: 0; border-radius: 0; background: #0e1016; font-family: "Geist Mono", ui-monospace, monospace; font-size: 0.8rem; line-height: 1.45; white-space: pre-wrap; word-break: break-word; color: var(--text); }
.log-pane.active { display: block; }
.log-frame-time { color: var(--text-muted); }
.log-frame-cat { display: none; color: var(--rig-primary); font-weight: 600; }
.log-pane.multi-category .log-frame-cat { display: inline; }
.process-toolbar { display: none; flex-wrap: wrap; align-items: center; gap: 0.35rem; padding: 0.4rem 1rem; border-bottom: 1px solid var(--surface-divider); background: #0e1016; }
.process-toolbar.active { display: flex; }
.process-chip { appearance: none; font: inherit; font-size: 0.7rem; font-weight: 600; padding: 0.15rem 0.55rem; border-radius: 999px; cursor: pointer; border: 1px solid var(--surface-border); background: transparent; color: var(--text-muted); }
.process-chip[aria-pressed="true"] { border-color: color-mix(in srgb, var(--rig-primary) 40%, var(--surface-border)); background: color-mix(in srgb, var(--rig-primary) 12%, transparent); color: var(--rig-primary); }
.session-stage > slopkit-chat.log-pane { min-height: 0; height: 100%; padding: 0; }
.log-line-err { color: #fca5a5; }
.session-auth-hint { margin: 0; padding: 0.45rem 1rem; border-bottom: 1px solid var(--surface-divider); background: #0e1016; color: var(--text-muted); font-size: 0.8rem; }
@media (max-width: 640px) {
  .session-nav { grid-template-columns: 1fr; padding: 0.3rem 0.6rem; }
  .session-nav-center { grid-column: 1; justify-content: flex-start; }
  /* The avatar and the status carry the identity; the full name is too wide for
     a phone and stays available in the Context tab. */
  .session-id { display: none; }
  .session-auth-hint { padding: 0.35rem 0.6rem; }
  .tab-btn, .process-chip { min-height: 2rem; display: inline-flex; align-items: center; }
}
"##;

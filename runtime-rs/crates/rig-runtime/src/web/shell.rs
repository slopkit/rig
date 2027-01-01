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
    let cards = format!("{base}chat/cards.js");
    // Tokens and reset arrive from the shared module; this family's rules follow
    // them, and a detail page's extra CSS follows those.
    let page_css = format!(
        "{}{}{CSS}{extra_css}",
        html::BRAND_BASE_CSS,
        html::BRAND_CHROME_CSS
    );
    html::document_head(html::Head {
        title,
        base: html::UiBase::Kit(base),
        page_css: &page_css,
        modules: &[
            ("@slopkit/", base),
            ("@slopkit/chat", &chat),
            ("@slopkit/chat/transport", &transport),
            ("@slopkit/chat/cards", &cards),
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
    // `sk-page` is the brand's page frame (`base.css`); a page adds its own.
    let body_class = if page.body_class.is_empty() {
        " class=\"sk-page\"".to_string()
    } else {
        format!(" class=\"sk-page {}\"", page.body_class)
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
        "creator" => {
            "Token saved. It starts sessions; stopping and prompting take the administrative token."
        }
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
        <input id="api-token" type="password" name="token" autocomplete="off" placeholder="RIG_RUNTIME_TOKEN" />
      </label>
      <button type="submit" class="sk-button sk-button--primary">Save</button>
    </form>
  </vk-modal>"##,
        status = esc(status),
    )
}

/// The SlopKit footer, with this runtime's version on its base line.
pub(super) fn site_footer() -> String {
    html::site_footer(&format!(
        "rig-runtime {}",
        rig_runtime_core::version::runtime_version()
    ))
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
    // On a phone the session tabs and Stop live in the header's menu. Close
    // that menu once a choice is made, as the site's menu closes on navigation.
    const moreMenu = document.querySelector(".sk-header__more");
    if (moreMenu) {{
      moreMenu.addEventListener("click", (event) => {{
        if (event.target.closest("[data-tab], .stop-btn, [data-open-settings], [data-open-connect-editor]")) {{
          moreMenu.open = false;
        }}
      }});
    }}
    // The product menu opens on hover for a mouse, as on rig.slopkit.dev; click
    // and keyboard use the popover's own toggle. The close delay lets the
    // pointer cross the gap between the mark and the menu.
    const fine = matchMedia("(hover: hover) and (pointer: fine)");
    document.querySelectorAll("[data-sk-switcher]").forEach((root) => {{
      const menu = root.querySelector("[popover]");
      if (!menu) return;
      let timer;
      const open = () => {{
        clearTimeout(timer);
        if (fine.matches && !menu.matches(":popover-open")) menu.showPopover();
      }};
      const close = () => {{
        clearTimeout(timer);
        timer = setTimeout(() => {{
          if (fine.matches && menu.matches(":popover-open")) menu.hidePopover();
        }}, 180);
      }};
      root.addEventListener("pointerenter", open);
      root.addEventListener("pointerleave", close);
      menu.addEventListener("pointerenter", open);
      menu.addEventListener("pointerleave", close);
    }});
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

pub(super) const CSS: &str = r##"
a { color: var(--vk-color-link, var(--rig-primary)); text-underline-offset: 0.2em; }
.sk-header__nav .sk-header__button { display: block; padding: 0.375rem 0.625rem; border: 0; border-radius: 6px; background: none; color: var(--sk-ink-2); font: inherit; font-size: 0.9375rem; cursor: pointer; transition: color 120ms var(--sk-ease), background-color 120ms var(--sk-ease); }
.sk-header__nav .sk-header__button:hover { color: var(--sk-ink); background: var(--sk-raised); }
.sk-header__more .sk-header__button { display: block; width: 100%; padding: 0.5rem 0.625rem; border: 0; border-radius: 8px; background: none; color: inherit; font: inherit; text-align: left; cursor: pointer; }
.sk-header__more .sk-header__button:hover { background: var(--sk-ground); }
.page-shell { width: min(var(--sk-width), 100% - 2 * var(--sk-gutter)); margin-inline: auto; padding: clamp(2.5rem, 6vw, 4rem) 0 0; }
.hero { margin-bottom: 1.25rem; min-width: 0; }
.hero-title { margin: 0 0 0.75rem; font-family: var(--sk-font-display); font-size: clamp(2rem, 4.5vw, 3rem); font-weight: 700; letter-spacing: var(--vk-tracking-tight, -0.035em); line-height: 1.05; text-wrap: balance; }
.hero-lede { margin: 0; max-width: 58ch; font-size: clamp(1.0625rem, 2vw, 1.25rem); line-height: 1.55; color: var(--sk-ink-2); }
.hero-row { display: grid; gap: 2rem; margin-bottom: 2.5rem; }
.hero-row .hero { margin-bottom: 0; }
.hero-row .stats-row { margin: 0; }
.stats-row { display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); margin: 0; }
.stat { appearance: none; display: block; min-width: 0; margin: 0; padding: 0 1.75rem; border: 0; background: none; color: inherit; font: inherit; text-align: left; cursor: pointer; }
.stat:first-child { padding-left: 0; }
.stat + .stat { border-left: 1px solid var(--sk-line); }
.stat:disabled { cursor: default; }
.stat:focus-visible { outline: 2px solid var(--sk-accent); outline-offset: 4px; border-radius: 4px; }
.stat-number, .stat-label { display: block; transition: color 120ms var(--sk-ease); }
.stat:not(:disabled):hover .stat-label { color: var(--sk-ink); }
.stat[aria-pressed="true"] .stat-label { color: var(--sk-ink); font-weight: 600; text-decoration: underline 2px var(--sk-accent); text-underline-offset: 0.35em; }
.stat-number { margin: 0; font-family: var(--sk-font-display); font-size: clamp(2rem, 4vw, 2.75rem); font-weight: 700; letter-spacing: -0.03em; line-height: 1; color: var(--sk-ink); font-variant-numeric: tabular-nums; }
.stat.is-zero .stat-number { color: var(--sk-ink-3); }
.stat.is-alert .stat-number { color: var(--danger-text); }
.stat-label { margin: 0.4rem 0 0; color: var(--sk-ink-3); font-size: 0.8125rem; }
@media (min-width: 900px) {
  .hero-row { display: flex; align-items: flex-end; justify-content: space-between; gap: 3rem; }
  .hero-row .stats-row { flex: none; grid-template-columns: repeat(5, auto); }
}
.list-head { display: flex; flex-wrap: wrap; align-items: center; gap: 0.75rem 1.25rem; margin: 3rem 0 1rem; padding-top: 1.75rem; border-top: 1px solid var(--sk-line); }
.new-session-btn { appearance: none; display: inline-flex; align-items: center; gap: 0.5rem; min-height: 2.25rem; padding: 0 0.875rem 0 0.75rem; border: 1px solid var(--sk-accent); border-radius: var(--vk-radius-md, 6px); background: var(--sk-accent); color: var(--vk-color-on-primary); font: inherit; font-size: 0.875rem; font-weight: 600; line-height: 1; cursor: pointer; transition: background-color 120ms var(--sk-ease), border-color 120ms var(--sk-ease), color 120ms var(--sk-ease); }
.new-session-btn:hover { border-color: var(--vk-color-primary-hover); background: var(--vk-color-primary-hover); }
.new-session-btn:focus-visible { outline: 2px solid var(--sk-accent); outline-offset: 2px; }
.new-session-btn[aria-expanded="true"] { border-color: var(--sk-line); background: transparent; color: var(--sk-ink); }
.new-session-icon { position: relative; width: 0.75rem; height: 0.75rem; transition: transform 160ms var(--sk-ease); }
.new-session-icon::before, .new-session-icon::after { content: ""; position: absolute; inset: 50% 0 auto; height: 2px; margin-top: -1px; border-radius: 1px; background: currentColor; }
.new-session-icon::after { transform: rotate(90deg); }
.new-session-btn[aria-expanded="true"] .new-session-icon { transform: rotate(45deg); }
.list-title { margin: 0; font-family: var(--sk-font-display); font-size: 1.25rem; font-weight: 600; letter-spacing: -0.02em; line-height: 1.2; }
#session-list[data-filter="running"] .catalog-row:not([data-status="running"]):not([data-status="creating"]),
#session-list[data-filter="idle"] .catalog-row:not([data-status="idle"]),
#session-list[data-filter="failed"] .catalog-row:not([data-status="failed"]),
#session-list[data-filter="archived"] .catalog-row:not([data-status="archived"]) { display: none; }
#session-list .catalog-list:not(:has(.catalog-row)) { display: none; }
.empty[hidden] { display: none; }
.empty .link-btn { margin-top: 0.25rem; }
.catalog-list { display: flex; flex-direction: column; gap: 0.75rem; margin: 0; padding: 0; list-style: none; }
.catalog-row { position: relative; display: grid; grid-template-columns: 4.5rem minmax(0, 1fr); column-gap: 1.25rem; row-gap: 0.75rem; align-items: center; padding: 1rem 1.25rem 1rem 1rem; border: 1px solid var(--sk-line); border-radius: 12px; background: var(--sk-raised); color: inherit; transition: border-color 160ms var(--sk-ease); }
.catalog-row:hover { border-color: color-mix(in srgb, var(--sk-accent) 50%, var(--sk-line)); }
.catalog-row[data-status="failed"] { border-color: color-mix(in srgb, var(--danger) 45%, var(--sk-line)); }
.catalog-row[data-status="archived"] { opacity: 0.7; }
.catalog-row > .avatar { grid-row: 1 / -1; align-self: center; width: 4.5rem; height: 4.5rem; }
.catalog-row-body { min-width: 0; }
.catalog-row-body h3 { margin: 0 0 0.15rem; font-family: var(--sk-font-display); font-size: 1.1875rem; font-weight: 600; letter-spacing: -0.02em; line-height: 1.25; color: var(--sk-ink); overflow-wrap: anywhere; }
.catalog-row-body h3 a { color: inherit; text-decoration: none; overflow-wrap: anywhere; }
.catalog-row-body h3 a:hover { text-decoration: underline; }
.row-link::after { content: ""; position: absolute; inset: 0; border-radius: inherit; }
.image-ref { position: relative; z-index: 1; width: fit-content; max-width: 100%; margin: 0; font-family: var(--sk-font-mono); font-size: 0.8125rem; color: var(--sk-ink-3); word-break: break-all; }
.image-ref a { color: inherit; text-decoration: none; }
.image-ref a:hover { color: var(--sk-ink); text-decoration: underline; }
.catalog-meta { display: flex; flex-wrap: wrap; gap: 0.25rem 1.25rem; margin: 0.5rem 0 0; font-size: 0.8125rem; color: var(--sk-ink-2); font-variant-numeric: tabular-nums; }
.meta-k { color: var(--sk-ink-3); margin-right: 0.35rem; }
.catalog-aside { position: relative; z-index: 1; display: flex; flex-direction: column; align-items: flex-end; gap: 0.6rem; }
@media (min-width: 768px) { .catalog-row { grid-template-columns: 4.5rem minmax(0, 1fr) auto; } }
.stop-form { margin: 0; }
.logs-btn, .stop-btn, .start-btn, .btn { appearance: none; display: inline-flex; align-items: center; justify-content: center; gap: 0.5rem; min-height: 2.25rem; padding: 0 0.875rem; border: 1px solid var(--sk-line); border-radius: var(--vk-radius-md, 6px); background: transparent; color: var(--sk-ink); font: inherit; font-size: 0.875rem; font-weight: 600; line-height: 1; text-decoration: none; white-space: nowrap; cursor: pointer; transition: background-color 120ms var(--sk-ease), border-color 120ms var(--sk-ease), color 120ms var(--sk-ease); }
.logs-btn:hover, .btn:hover { background: var(--sk-ground); text-decoration: none; }
.start-btn, .btn-primary { border-color: var(--sk-accent); background: var(--sk-accent); color: var(--vk-color-on-primary); }
.start-btn:hover, .btn-primary:hover { border-color: var(--vk-color-primary-hover); background: var(--vk-color-primary-hover); }
.stop-btn { border-color: color-mix(in srgb, var(--danger) 55%, var(--sk-line)); color: var(--danger-text); }
.stop-btn:hover { background: var(--danger-bg); }
.start-btn:disabled, .stop-btn:disabled, .btn:disabled { cursor: not-allowed; opacity: 0.45; }
.aside-actions { display: flex; flex-wrap: wrap; gap: 0.5rem; justify-content: flex-end; }
.start-panel { margin: 0 0 1.25rem; padding: 1.5rem; border: 1px solid var(--sk-line); border-radius: 12px; }
.start-panel[hidden] { display: none; }
.start-form { margin: 0; }
.start-foot { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: stretch; gap: 0.75rem; }
.start-foot .start-btn { padding-inline: 1.5rem; }
.start-body { display: grid; gap: 1rem; }
.start-hint { margin: 0; padding: 0.75rem 1rem; border: 1px solid var(--sk-line); border-radius: 10px; background: var(--sk-raised); font-size: 0.9375rem; color: var(--sk-ink-2); }
.link-btn { appearance: none; background: none; border: 0; padding: 0; font: inherit; color: var(--vk-color-link, var(--sk-accent)); text-decoration: underline; text-underline-offset: 0.2em; cursor: pointer; }
.start-fields { display: grid; gap: 1rem; }
@media (min-width: 768px) { .start-fields { grid-template-columns: minmax(16rem, 22rem) 1fr 1fr; align-items: stretch; } }
.start-form label, .field-label { display: flex; flex-direction: column; gap: 0.375rem; font-size: 0.875rem; font-weight: 500; color: var(--sk-ink); }
.start-form input, .start-form textarea, .token-form input, .input { font: inherit; font-size: 0.9375rem; font-weight: 400; padding: 0.55rem 0.75rem; border: 1px solid var(--sk-line); border-radius: var(--vk-radius-md, 6px); background: var(--surface-sunken); color: var(--sk-ink); }
.start-form textarea { min-height: 4.5rem; resize: vertical; }
#start-env { font-family: var(--sk-font-mono); font-size: 0.8125rem; line-height: 1.5; }
.start-form input:focus, .start-form textarea:focus, .token-form input:focus, .input:focus { outline: 2px solid var(--sk-accent); outline-offset: -1px; }
.start-form ::placeholder, .token-form ::placeholder, .input::placeholder { color: var(--sk-ink-3); }
.start-form textarea:disabled, .start-form input:disabled { opacity: 0.6; cursor: not-allowed; }
.start-cmd { margin: 0; padding: 0.75rem 1rem; border: 1px solid var(--term-line); border-radius: 10px; background: var(--term-bg); font-family: var(--sk-font-mono); font-size: 0.8125rem; line-height: 1.5; color: var(--term-text); white-space: pre-wrap; overflow-wrap: anywhere; }
.start-cmd .prompt { color: var(--term-accent); user-select: none; }
.start-cmd .flag { color: var(--term-dim); }
.start-cmd .str { color: var(--term-accent); }
.agent-field { min-width: 0; }
.agent-picker { position: relative; min-height: 4.5rem; }
.agent-picker vk-combobox { display: block; min-height: 4.5rem; }
.agent-picker vk-combobox::part(wrapper) { min-height: 4.5rem; align-items: stretch; padding: 0.35rem 0.35rem 0.35rem 0.55rem; background: var(--surface-sunken); }
.agent-picker-face { pointer-events: none; position: absolute; inset: 1px 2.5rem 1px 1px; display: flex; align-items: center; gap: 0.75rem; padding: 0.35rem 0.45rem; }
.agent-picker:has(.agent-picker-face:not(.is-empty)) vk-combobox:not([open])::part(input) { color: transparent; caret-color: transparent; }
.agent-picker-face.is-empty { display: none; }
.agent-picker vk-combobox[open] ~ .agent-picker-face { display: none; }
.agent-picker-copy { display: flex; flex-direction: column; align-items: flex-start; gap: 0.15rem; min-width: 0; }
.agent-picker-name { font-size: 1rem; font-weight: 600; color: var(--sk-ink); letter-spacing: -0.01em; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 100%; }
.agent-picker-note { font-size: 0.75rem; color: var(--warn); }
.agent-picker-note[hidden] { display: none; }
.start-error { margin: 0.35rem 0 0; font-size: 0.8125rem; color: var(--danger-text); }
.start-error[hidden] { display: none; }
.token-status { margin: 0 0 0.9rem; font-size: 0.9375rem; color: var(--sk-ink-2); }
.token-form { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 0.75rem; margin: 0; }
.token-form label { display: flex; flex-direction: column; gap: 0.375rem; font-size: 0.875rem; font-weight: 500; color: var(--sk-ink); min-width: min(100%, 18rem); flex: 1; }
.avatar { width: 3rem; height: 3rem; border-radius: 50%; object-fit: cover; background: var(--sk-ground); box-shadow: inset 0 0 0 1px var(--sk-line); flex-shrink: 0; }
.avatar-sm { width: 2.25rem; height: 2.25rem; }
.avatar-lg { width: 5.5rem; height: 5.5rem; }
.chip { display: inline-flex; align-items: center; gap: 0.45rem; padding: 0.25rem 0.65rem 0.25rem 0.55rem; border: 1px solid color-mix(in srgb, var(--sk-accent) 40%, var(--sk-line)); border-radius: 999px; background: var(--vk-color-primary-subtle); font-size: 0.8125rem; font-weight: 600; line-height: 1.2; color: var(--sk-accent); white-space: nowrap; }
.chip::before { content: ""; width: 0.45rem; height: 0.45rem; border-radius: 50%; background: currentColor; flex: none; }
.chip-running::before { animation: chip-pulse 1.8s var(--sk-ease) infinite; }
.chip-creating { border-color: color-mix(in srgb, var(--warn) 40%, var(--sk-line)); background: var(--warn-bg); color: var(--warn); }
.chip-creating::before { animation: chip-blink 1.1s steps(2, jump-none) infinite; }
.chip-failed { border-color: color-mix(in srgb, var(--danger) 45%, var(--sk-line)); background: var(--danger-bg); color: var(--danger-text); }
.chip-muted { border-color: var(--sk-line); background: transparent; color: var(--sk-ink-3); }
@keyframes chip-pulse { 0% { box-shadow: 0 0 0 0 color-mix(in srgb, currentColor 55%, transparent); } 70%, 100% { box-shadow: 0 0 0 0.4rem transparent; } }
@keyframes chip-blink { 50% { opacity: 0.25; } }
.tag { display: inline-flex; align-items: center; padding: 0.1rem 0.45rem; border: 1px solid var(--sk-line); border-radius: 4px; background: var(--sk-raised); font-family: var(--sk-font-mono); font-size: 0.8125rem; color: var(--sk-ink-2); }
.session-error { flex-basis: 100%; margin: 0.35rem 0 0; padding: 0.65rem 0.85rem; border: 1px solid color-mix(in srgb, var(--danger) 45%, var(--sk-line)); border-radius: 10px; background: var(--danger-bg); color: var(--danger-text); font-family: var(--sk-font-mono); font-size: 0.8125rem; white-space: pre-wrap; word-break: break-word; }
.session-error-inline { margin: 0.5rem 0 0; font-family: var(--sk-font-mono); font-size: 0.8125rem; color: var(--danger-text); display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; word-break: break-word; }
.empty { margin: 0; padding: 2.5rem 1.5rem; border: 1px dashed var(--sk-line); border-radius: 12px; color: var(--sk-ink-2); text-align: center; }
.empty strong { display: block; margin-bottom: 0.35rem; font-family: var(--sk-font-display); font-size: 1.1875rem; font-weight: 600; color: var(--sk-ink); }
.empty code { padding: 0.1em 0.35em; border-radius: 4px; background: var(--sk-raised); box-shadow: inset 0 0 0 1px var(--sk-line); }
.panel { padding: 2rem; border: 1px solid var(--sk-line); border-radius: 12px; background: var(--sk-raised); }
.panel.is-error { border-color: color-mix(in srgb, var(--danger) 45%, var(--sk-line)); }
.panel .hero-title { font-size: clamp(1.75rem, 3.5vw, 2.25rem); }
.panel-actions { display: flex; flex-wrap: wrap; gap: 0.75rem; margin: 1.5rem 0 0; }
@media (max-width: 767px) {
  .page-shell { padding-top: 2rem; }
  .catalog-row { grid-template-columns: 3.75rem minmax(0, 1fr); padding: 1rem; }
  .catalog-row > .avatar { grid-row: 1 / span 2; align-self: start; width: 3.75rem; height: 3.75rem; }
  .catalog-aside { grid-column: 2; flex-direction: row; align-items: center; justify-content: space-between; }
  .aside-actions { justify-content: flex-start; }
  .logs-btn, .stop-btn, .start-btn { min-height: 2.75rem; }
  .stat { padding: 0 0.625rem; }
  .stat-label { font-size: 0.75rem; }
  .panel { padding: 1.25rem; }
  .start-panel { padding: 1.25rem; }
  .start-foot { grid-template-columns: 1fr; }
}
"##;

pub(super) const DETAIL_CSS: &str = r##"
html { height: 100%; min-height: 0; }
body.session-page { display: flex; flex-direction: column; height: 100vh; height: 100dvh; min-height: 0; overflow: hidden; }
.agent-card { width: min(46rem, 100% - 2 * var(--sk-gutter)); margin-inline: auto; padding: clamp(2rem, 5vw, 3.5rem) 0 0; display: flex; flex-direction: column; gap: 1.25rem; }
.agent-card-back { margin: 0; font-size: 0.875rem; }
.agent-card-back a { color: var(--sk-ink-2); text-decoration: none; }
.agent-card-back a:hover { color: var(--sk-ink); text-decoration: underline; }
.agent-card-head { display: flex; align-items: center; gap: 1.25rem; }
.agent-card-head > div { display: flex; flex-direction: column; align-items: flex-start; gap: 0.5rem; min-width: 0; }
.agent-card-head h1 { margin: 0; font-family: var(--sk-font-display); font-size: clamp(2rem, 4.5vw, 3rem); font-weight: 700; letter-spacing: var(--vk-tracking-tight, -0.035em); line-height: 1.05; overflow-wrap: anywhere; }
.agent-card-desc { margin: 0; max-width: 58ch; font-size: clamp(1.0625rem, 2vw, 1.25rem); line-height: 1.55; color: var(--sk-ink-2); }
.agent-card-note { margin: 0; color: var(--sk-ink-2); font-size: 0.9375rem; }
.agent-card-image { margin: 0; overflow-x: auto; white-space: nowrap; }
.callout { margin: 0; padding: 0.875rem 1rem; border: 1px solid color-mix(in srgb, var(--warn) 40%, var(--sk-line)); border-radius: 10px; background: var(--warn-bg); color: var(--sk-ink-2); font-size: 0.9375rem; }
.callout code { color: var(--sk-ink); }
.agent-card-section { margin-top: 1.5rem; padding-top: 1.5rem; border-top: 1px solid var(--sk-line); }
.agent-card-section h2 { margin: 0 0 1rem; font-family: var(--sk-font-display); font-size: 1.625rem; font-weight: 600; }
.fields { width: 100%; border-collapse: collapse; font-size: 0.9375rem; margin: 0 0 1rem; }
.fields th, .fields td { padding: 0.5rem 0.875rem 0.5rem 0; border-bottom: 1px solid var(--sk-line); text-align: left; vertical-align: top; }
.fields th { color: var(--sk-ink-3); font-size: 0.8125rem; font-weight: 600; }
.fields td:first-child { color: var(--sk-ink); font-family: var(--sk-font-mono); font-size: 0.875rem; white-space: nowrap; }
.fields td { color: var(--sk-ink-2); }
.req { color: var(--warn); font-weight: 600; }
.agent-card .connect-editor { margin: 0; }
.connect-editor { border: 1px solid var(--sk-line); border-radius: 12px; background: var(--sk-raised); }
.connect-editor summary { display: flex; align-items: center; gap: 0.5rem; padding: 1rem 1.25rem; cursor: pointer; font-family: var(--sk-font-display); font-size: 1.0625rem; font-weight: 600; list-style: none; }
.connect-editor summary::-webkit-details-marker { display: none; }
.connect-editor summary::after { content: ""; margin-left: auto; width: 0.45rem; height: 0.45rem; border-right: 1.5px solid currentColor; border-bottom: 1.5px solid currentColor; transform: rotate(45deg); transition: transform 160ms var(--sk-ease); }
.connect-editor[open] summary { border-bottom: 1px solid var(--sk-line); }
.connect-editor[open] summary::after { transform: rotate(-135deg); }
.connect-editor .connect-editor-body { padding: 1rem 1.25rem 1.25rem; }
.connect-editor-body { display: flex; flex-direction: column; align-items: flex-start; gap: 0.75rem; }
.connect-editor-body p { margin: 0; color: var(--sk-ink-2); font-size: 0.9375rem; }
.connect-editor-body .connect-editor-note { font-size: 0.875rem; color: var(--sk-ink-3); }
.connect-editor-body pre { align-self: stretch; margin: 0; padding: 0.875rem 1rem; border: 1px solid var(--term-line); border-radius: 10px; background: var(--term-bg); color: var(--term-text); font-family: var(--sk-font-mono); font-size: 0.8125rem; line-height: 1.55; overflow-x: auto; }
.connect-editor-body #connect-editor-mint { display: inline-flex; align-items: center; min-height: 2.25rem; padding: 0 0.875rem; border: 1px solid var(--sk-accent); border-radius: var(--vk-radius-md, 6px); background: var(--sk-accent); color: var(--vk-color-on-primary); font-weight: 600; font-size: 0.875rem; text-decoration: none; }
.connect-editor-body #connect-editor-mint:hover { background: var(--vk-color-primary-hover); }
.connect-editor-body #connect-editor-mint:disabled { opacity: 0.5; cursor: progress; }
.connect-editor-modal { position: fixed; inset: 0; margin: auto; width: min(36rem, calc(100% - 2rem)); max-height: calc(100vh - 4rem); overflow: auto; padding: 0; border: 1px solid var(--sk-line); border-radius: 12px; background: var(--sk-raised); color: var(--sk-ink); box-shadow: 0 1px 2px rgb(0 0 0 / 0.08), 0 16px 40px -12px rgb(0 0 0 / 0.35); }
.connect-editor-modal[open] { animation: modal-in 160ms var(--sk-ease); }
.connect-editor-modal::backdrop { background: var(--vk-color-overlay, rgb(3 5 9 / 0.6)); }
.connect-editor-modal .connect-editor-body { padding: 1.25rem; }
.connect-editor-head { align-self: stretch; display: flex; align-items: center; justify-content: space-between; gap: 1rem; }
.connect-editor-head h2 { margin: 0; font-family: var(--sk-font-display); font-size: 1.1875rem; font-weight: 600; }
.connect-editor-head .link-btn { color: var(--sk-ink-2); text-decoration: none; }
.connect-editor-head .link-btn:hover { color: var(--sk-ink); text-decoration: underline; }
@keyframes modal-in { from { opacity: 0; transform: translateY(-4px); } }
.session-nav { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: 1rem; padding: 0.625rem max(var(--sk-gutter), (100% - var(--sk-width)) / 2); border-bottom: 1px solid var(--sk-line); }
.session-nav-center { display: flex; align-items: center; gap: 0.75rem; min-width: 0; }
.session-nav-actions { justify-self: end; display: flex; align-items: center; gap: 0.5rem; }
.session-id { margin: 0; font-family: var(--sk-font-display); font-size: 1.0625rem; font-weight: 600; letter-spacing: -0.02em; line-height: 1.2; min-width: 0; overflow-wrap: anywhere; }
/* The session tabs and Stop join the header's phone menu; above the header's
   breakpoint they sit inline in the session bar instead. */
.nav-session-actions { display: none; }
.nav-tab[aria-selected="true"] { color: var(--sk-ink); font-weight: 600; box-shadow: inset 2px 0 0 var(--sk-accent); }
@media (max-width: 44rem) {
  .nav-session-actions { display: flex; flex-direction: column; gap: 0.15rem; margin-top: 0.25rem; padding-top: 0.375rem; border-top: 1px solid var(--sk-line); }
  .nav-session-actions .nav-tabs { display: flex; flex-direction: column; gap: 0; padding: 0; border: 0; background: none; }
  .nav-session-actions .nav-tab { display: block; width: 100%; padding: 0.5rem 0.625rem; border: 0; border-radius: 8px; background: none; color: inherit; font: inherit; text-align: left; cursor: pointer; }
  .nav-session-actions .nav-tab:hover { background: var(--sk-ground); }
  .nav-session-actions .nav-tab[aria-selected="true"] { box-shadow: none; background: var(--sk-ground); }
  .nav-session-actions .stop-form { margin: 0.375rem 0 0; }
  .nav-session-actions .stop-btn { width: 100%; }
  .session-nav-actions { display: none; }
}
.tabs { display: flex; gap: 0.25rem; }
.tab-btn { appearance: none; font: inherit; font-size: 0.9375rem; padding: 0.375rem 0.625rem; border: 0; border-radius: 6px; background: none; color: var(--sk-ink-2); cursor: pointer; transition: color 120ms var(--sk-ease), background-color 120ms var(--sk-ease); }
.tab-btn:hover { color: var(--sk-ink); background: var(--sk-raised); }
.tab-btn[aria-selected="true"] { color: var(--sk-ink); border-radius: 0; box-shadow: inset 0 -2px 0 var(--sk-accent); }
.session-page .session-error { margin: 0.75rem var(--sk-gutter); }
.session-stage { flex: 1; min-height: 0; position: relative; }
.log-pane { display: none; margin: 0; padding: 1rem var(--sk-gutter); position: absolute; inset: 0; overflow: auto; border: 0; border-radius: 0; background: var(--term-bg); font-family: var(--sk-font-mono); font-size: 0.8125rem; line-height: 1.6; white-space: pre-wrap; word-break: break-word; color: var(--term-text); scrollbar-color: #3a4150 transparent; }
.log-pane.active { display: block; }
.log-frame-time { color: var(--term-dim); }
.log-frame-cat { display: none; color: var(--term-accent); font-weight: 600; }
.log-pane.multi-category .log-frame-cat { display: inline; }
.process-toolbar { display: none; flex-wrap: wrap; align-items: center; gap: 0.375rem; padding: 0.625rem var(--sk-gutter); border-bottom: 1px solid var(--term-bar); background: var(--term-bg); }
.process-toolbar.active { display: flex; }
.process-chip { appearance: none; font: inherit; font-family: var(--sk-font-mono); font-size: 0.75rem; font-weight: 600; padding: 0.2rem 0.6rem; border: 1px solid var(--term-line); border-radius: 4px; background: transparent; color: var(--term-dim); cursor: pointer; }
.process-chip[aria-pressed="true"] { border-color: color-mix(in srgb, var(--term-accent) 45%, var(--term-line)); color: var(--term-accent); }
.session-stage > slopkit-chat.log-pane { min-height: 0; height: 100%; padding: 0; }
.session-stage > slopkit-chat { background: var(--sk-ground); }
.log-line-err { color: #fca5a5; }
.session-auth-hint { margin: 0; padding: 0.625rem var(--sk-gutter); border-bottom: 1px solid var(--sk-line); background: var(--sk-raised); color: var(--sk-ink-2); font-size: 0.875rem; }
@media (max-width: 640px) {
  .session-nav { grid-template-columns: 1fr; padding: 0.45rem 0.9rem; }
  .session-nav-center { justify-content: flex-start; }
  /* The avatar and the status carry the identity; the full name is too wide for
     a phone and stays available in the Context tab. */
  .session-id { display: none; }
  .session-auth-hint { padding: 0.5rem 0.9rem; }
  .agent-card-head .avatar-lg { width: 4rem; height: 4rem; }
  .tab-btn, .process-chip { min-height: 2.5rem; display: inline-flex; align-items: center; }
}
"##;

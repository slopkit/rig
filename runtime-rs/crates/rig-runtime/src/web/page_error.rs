//! The error page: a failed form or route still renders the site chrome.

use rig_core::core::html::{esc, NavItem};

use super::shell::{document_head, page_scripts, settings_panel, site_navbar};

/// A form or route failed. Render a page, not a bare text body: the browser
/// keeps the session list and a link back.
pub(super) fn render_error_page(title: &str, message: &str, token_state: &str) -> String {
    format!(
        r##"{head}
<body>
  {navbar}
  <div class="page-shell">
    <div class="hero">
      <h1 class="hero-title">{title}</h1>
      <p class="hero-lede">{message}</p>
      <p><a class="chip" href="/">Back to sessions</a></p>
    </div>
  </div>
  {settings}
  {scripts}
</body>
</html>
"##,
        head = document_head(title, ""),
        navbar = site_navbar(Some(NavItem::Sessions), ""),
        title = esc(title),
        message = esc(message),
        settings = settings_panel(token_state),
        scripts = page_scripts(""),
    )
}

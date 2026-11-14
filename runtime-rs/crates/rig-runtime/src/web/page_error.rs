//! The error page: a failed form or route still renders the site chrome.

use rig_core::core::html::{esc, NavItem};

use super::shell::{page_document, page_scripts, site_navbar, Page};

/// A form or route failed. Render a page, not a bare text body: the browser
/// keeps the session list and a link back.
pub(super) fn render_error_page(title: &str, message: &str, token_state: &str) -> String {
    let body = format!(
        r##"  <div class="page-shell">
    <div class="hero">
      <h1 class="hero-title">{title}</h1>
      <p class="hero-lede">{message}</p>
      <p><a class="chip" href="/">Back to sessions</a></p>
    </div>
  </div>"##,
        title = esc(title),
        message = esc(message),
    );
    page_document(Page {
        title,
        css: "",
        body_class: "",
        navbar: site_navbar(Some(NavItem::Sessions), ""),
        body,
        token_state,
        scripts: page_scripts(""),
    })
}

//! The error page: a failed form or route still renders the site chrome.

use rig_core::core::html::{esc, NavItem};

use super::shell::{page_document, page_scripts, site_footer, site_navbar, Page};

/// A form or route failed. Render a page, not a bare text body: the browser
/// keeps the session list and a link back.
pub(super) fn render_error_page(title: &str, message: &str, token_state: &str) -> String {
    let body = format!(
        r##"  <main class="page-shell sk-main" id="main">
    <div class="hero panel is-error">
      <h1 class="hero-title">{title}</h1>
      <p class="hero-lede">{message}</p>
      <p class="panel-actions"><a class="sk-button" href="/">Back to sessions</a></p>
    </div>
  </main>
  {footer}"##,
        title = esc(title),
        message = esc(message),
        footer = site_footer(),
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

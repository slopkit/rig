//! The agent card: identity, what the agent declares, and the editor block.

use rig_core::core::html::{esc, NavItem};
use rig_runtime_core::web::StartAgentOption;

use super::connect_editor::connect_editor;
use super::shell::{page_document, page_scripts, site_footer, site_navbar, Page, DETAIL_CSS};

/// The agent card page: identity, what it declares, and the editor block.
pub(super) fn render_agent_page(agent: &StartAgentOption, token_state: &str) -> String {
    let valid = token_state == "valid";
    let secrets = if agent.secrets.is_empty() {
        String::new()
    } else {
        let rows: String = agent
            .secrets
            .iter()
            .map(|secret| {
                format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                    esc(&secret.name),
                    if secret.required {
                        "<span class=\"req\">required</span>"
                    } else {
                        "optional"
                    },
                    esc(secret.description.as_deref().unwrap_or("")),
                )
            })
            .collect();
        format!(
            r#"<section class="agent-card-section"><h2>Secrets</h2>
      <table class="fields"><thead><tr><th>Name</th><th>Need</th><th>Description</th></tr></thead><tbody>{rows}</tbody></table>
      <p class="agent-card-note">Declared by this agent's layers. The runtime resolves them from its own environment when a session starts.</p></section>"#
        )
    };
    let pull_note = if agent.pulled {
        String::new()
    } else {
        "<p class=\"callout\">Not pulled yet. <code>rig pull</code> this image, or start it once, before connecting.</p>".to_string()
    };
    let description = if agent.description.trim().is_empty() {
        String::new()
    } else {
        format!(
            "<p class=\"agent-card-desc\">{}</p>",
            esc(&agent.description)
        )
    };
    let body = format!(
        r##"<main class="agent-card sk-main" id="main">
    <p class="agent-card-back"><a href="/">&larr; Back to sessions</a></p>
    <header class="agent-card-head">
      <img class="avatar avatar-lg" src="{avatar}" data-avatar-fallback="{fallback}" alt="" />
      <div>
        <h1>{name}</h1>
        <span class="tag">:{tag}</span>
      </div>
    </header>
    {description}
    <pre class="agent-card-image">{image}</pre>
    {pull_note}
    {connect}
    {secrets}
  </main>
  {footer}"##,
        avatar = esc(&agent.avatar_src),
        fallback = esc(&agent.avatar_src),
        name = esc(&agent.name),
        tag = esc(&agent.tag),
        description = description,
        image = esc(&agent.image),
        pull_note = pull_note,
        connect = if valid {
            connect_editor_block(&agent.image)
        } else {
            "<p class=\"callout\">Set an API token in <button type=\"button\" class=\"link-btn\" data-open-settings>Settings</button> to mint a connect ticket.</p>"
                .to_string()
        },
        secrets = secrets,
        footer = site_footer(),
    );
    let title = format!("{} — SlopKit Rig", agent.name);
    page_document(Page {
        title: &title,
        css: DETAIL_CSS,
        body_class: "agent-page",
        navbar: site_navbar(Some(NavItem::Sessions), ""),
        body,
        token_state,
        scripts: page_scripts(""),
    })
}

/// The agent card frames the shared block in a disclosure; the frame is the only
/// thing this page owns.
fn connect_editor_block(agent: &str) -> String {
    format!(
        r#"<details class="connect-editor" id="connect-editor">
    <summary>Connect an editor</summary>
    <div class="connect-editor-body">
{}
    </div>
  </details>"#,
        connect_editor(agent, None)
    )
}

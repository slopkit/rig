//! The agent card: identity, what the agent declares, and the editor block.

use rig_core::core::html::{esc, NavItem};
use rig_runtime_core::web::StartAgentOption;

use super::connect_editor::connect_editor;
use super::shell::{page_document, page_scripts, site_navbar, Page, DETAIL_CSS};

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
                    "<li><code>{}</code>{}</li>",
                    esc(&secret.name),
                    if secret.required { " (required)" } else { "" }
                )
            })
            .collect();
        format!(
            r#"<section class="agent-card-section"><h2>Secrets</h2><ul class="agent-card-list">{rows}</ul>
      <p class="agent-card-note">Declared by this agent's layers. The runtime resolves them from its own environment when a session starts.</p></section>"#
        )
    };
    let pull_note = if agent.pulled {
        String::new()
    } else {
        "<p class=\"agent-card-note\">Not pulled yet. <code>rig pull</code> this image, or start it once, before connecting.</p>".to_string()
    };
    let body = format!(
        r##"<main class="agent-card">
    <header class="agent-card-head">
      <img class="avatar avatar-lg" src="{avatar}" data-avatar-fallback="{fallback}" alt="" />
      <div>
        <h1>{name}</h1>
        <span class="chip">{tag}</span>
      </div>
    </header>
    <p class="agent-card-desc">{description}</p>
    <p class="agent-card-note"><code>{image}</code></p>
    {pull_note}
    {connect}
    {secrets}
    <p class="agent-card-note"><a href="/">Back to sessions</a></p>
  </main>"##,
        avatar = esc(&agent.avatar_src),
        fallback = esc(&agent.avatar_src),
        name = esc(&agent.name),
        tag = esc(&agent.tag),
        description = esc(&agent.description),
        image = esc(&agent.image),
        pull_note = pull_note,
        connect = if valid {
            connect_editor_block(&agent.image, None)
        } else {
            "<p class=\"agent-card-note\">Set an API token in Settings to mint a connect ticket.</p>"
                .to_string()
        },
        secrets = secrets,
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
fn connect_editor_block(agent: &str, session: Option<&str>) -> String {
    format!(
        r#"<details class="connect-editor" id="connect-editor">
    <summary>Connect an editor</summary>
    <div class="connect-editor-body">
{}
    </div>
  </details>"#,
        connect_editor(agent, session)
    )
}

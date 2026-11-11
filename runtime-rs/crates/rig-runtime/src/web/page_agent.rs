//! The agent card: identity, what the agent declares, and the editor block.

use rig_core::core::html::{self, esc, NavItem};
use rig_runtime_core::web::StartAgentOption;

use super::shell::{document_head, page_scripts, settings_panel, site_navbar, DETAIL_CSS};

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
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
  {head}
</head>
<body class="agent-page">
  {navbar}
  {body}
  {settings}
  {scripts}
</body>
</html>
"##,
        head = document_head(&format!("{} — SlopKit Rig", agent.name), DETAIL_CSS),
        navbar = site_navbar(Some(NavItem::Sessions), ""),
        body = body,
        settings = settings_panel(token_state),
        scripts = page_scripts(""),
    )
}

/// The "connect an editor" block, on a session page or an agent card.
///
/// The page cannot mint a ticket at render time: that would put a credential in
/// every cached response. It mints one on click, with the cookie the page already
/// has, and shows the command and the `rig://` link that follow from it. With a
/// session it also offers the pinned command, which is how the runtime hands one
/// existing session back to an editor.
fn connect_editor_block(agent: &str, session: Option<&str>) -> String {
    format!(
        r##"<details class="connect-editor" id="connect-editor">
    <summary>Connect an editor</summary>
    <div class="connect-editor-body">
      <p>Run this in a terminal, or open the link. Both set the runtime and add the agent to your editor.</p>
      <button type="button" class="link-btn" id="connect-editor-mint">Show command</button>
      <pre id="connect-editor-output" hidden></pre>
      <p class="connect-editor-note">Then start a thread in the editor and pick the entry rig added. A pinned session stays here for <code>rig acp --session</code>.</p>
      {card}
    </div>
  </details>
  <script>
    (() => {{
      const agent = {agent};
      const session = {session};
      const button = document.getElementById("connect-editor-mint");
      const output = document.getElementById("connect-editor-output");
      if (!button || !output) return;
      button.addEventListener("click", async () => {{
        button.disabled = true;
        try {{
          const response = await fetch("/v1/connect-tickets", {{ method: "POST", credentials: "same-origin" }});
          if (!response.ok) throw new Error("the runtime refused to mint a ticket");
          const {{ ticket }} = await response.json();
          const runtime = location.origin;
          const params = new URLSearchParams({{ runtime, agent, ticket }});
          const link = "rig://acp?" + params.toString();
          const lines = ["rig acp --link '" + link + "'"];
          if (session) {{
            lines.push("");
            lines.push("rig acp --runtime " + runtime + " --agent " + agent + " --session " + session);
          }}
          output.textContent = lines.join("\n");
          output.hidden = false;
        }} catch (error) {{
          output.textContent = String(error);
          output.hidden = false;
        }} finally {{
          button.disabled = false;
        }}
      }});
    }})();
  </script>"##,
        agent = html::script_json(agent),
        session = html::script_json(session.unwrap_or_default()),
        card = match session {
            Some(_) => format!(
                r#"<p class="connect-editor-note"><a href="/agents/{}">Agent card</a>: image, secrets, and a connect command without a session.</p>"#,
                rig_core::core::url::encode_path_segment(agent)
            ),
            None => String::new(),
        },
    )
}

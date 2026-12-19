//! The "connect an editor" block the agent card and the session page both show.
//!
//! Both pages offer the same thing: mint a ticket on click, then hand back the
//! `rig://acp?…` link and the commands that follow from it. Everything inside the
//! block lives here; a caller owns only the frame it sits in (a `<details>` on the
//! card, a `<dialog>` on a session page). One copy because the link and the
//! `rig acp --link` / `rig acp --session` lines have to agree with the CLI that
//! reads them, and a second copy is how they stop agreeing.
//!
//! The page cannot mint a ticket at render time: that would put a credential in
//! every cached response. It mints one on click, with the cookie the page already
//! has. A session page also offers the pinned command, which is how the runtime
//! hands one existing session back to an editor.

use rig_core::core::html::script_json;
use rig_core::core::url::encode_path_segment;

/// The block's inner markup: the sentence, the mint button, the output slot, the
/// notes, the card link when there is a session, and the script that fills them
/// in. It ends with `</script>`, so a caller closes its frame after it.
const CONNECT_EDITOR: &str = r#"      <p>Run this in a terminal, or open the link. Both set the runtime and add the agent to your editor.</p>
      <button type="button" class="link-btn" id="connect-editor-mint">Show command</button>
      <pre id="connect-editor-output" hidden></pre>
      <p class="connect-editor-note">Then start a thread in the editor and pick the entry rig added. A pinned session stays here for <code>rig acp --session</code>.</p>
__AGENT_CARD__      <script>
        (() => {
          const agent = __AGENT__;
          const session = __SESSION__;
          const button = document.getElementById("connect-editor-mint");
          const output = document.getElementById("connect-editor-output");
          if (!button || !output) return;
          button.addEventListener("click", async () => {
            button.disabled = true;
            try {
              // On a session page the ticket also hands that session to the
              // token, so the pinned command below reaches it.
              const response = await fetch("/v1/connect-tickets", session
                ? { method: "POST", credentials: "same-origin", headers: { "content-type": "application/json" }, body: JSON.stringify({ session }) }
                : { method: "POST", credentials: "same-origin" });
              if (!response.ok) throw new Error("the runtime refused to mint a ticket");
              const { ticket } = await response.json();
              const runtime = location.origin;
              const params = new URLSearchParams({ runtime, agent, ticket });
              const link = "rig://acp?" + params.toString();
              const lines = ["rig acp --link '" + link + "'"];
              if (session) {
                lines.push("");
                lines.push("rig acp --runtime " + runtime + " --agent " + agent + " --session " + session);
              }
              output.textContent = lines.join("\n");
              output.hidden = false;
            } catch (error) {
              output.textContent = String(error);
              output.hidden = false;
            } finally {
              button.disabled = false;
            }
          });
        })();
      </script>"#;

/// The block's body for `agent`, pinned to `session` when the page has one.
pub(super) fn connect_editor(agent: &str, session: Option<&str>) -> String {
    let agent_card = match session {
        Some(_) => format!(
            "      <p class=\"connect-editor-note\"><a href=\"/agents/{}\">Agent card</a>: image, secrets, and a connect command without a session.</p>\n",
            encode_path_segment(agent)
        ),
        None => String::new(),
    };
    CONNECT_EDITOR
        .replace("__AGENT_CARD__", &agent_card)
        .replace("__AGENT__", &script_json(agent))
        .replace("__SESSION__", &script_json(session.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_session_the_block_offers_only_the_link() {
        let block = connect_editor("deepwriter", None);
        assert!(block.contains("const agent = \"deepwriter\";"));
        assert!(block.contains("const session = \"\";"));
        assert!(block.contains("\"rig://acp?\""));
        // The pinned command is guarded, so a card cannot print one.
        assert!(block.contains("if (session) {"));
        // The agent card is the page itself; it does not link to itself.
        assert!(!block.contains("Agent card</a>"));
        // Every placeholder is filled: a new one cannot be forgotten.
        assert!(!block.contains("__"), "{block}");
    }

    #[test]
    fn a_session_block_pins_the_command_and_links_the_card() {
        let block = connect_editor("deepwriter", Some("review-mr-42"));
        assert!(block.contains("const session = \"review-mr-42\";"));
        assert!(block.contains("rig acp --runtime "));
        assert!(block.contains("--session "));
        assert!(block.contains("/agents/deepwriter\">Agent card</a>"));
        assert!(block.contains("JSON.stringify({ session })"));
    }
}

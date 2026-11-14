//! The session page: the tab bar, the stage, the failure line, the editor modal,
//! and the two scripts it fills with this session's data.

use rig_core::core::html::{self, esc};

use super::script_chat::CHAT_SCRIPT;
use super::script_process::PROCESS_SCRIPT;
use super::shell::{page_document, page_scripts, site_navbar, stop_form, Page, DETAIL_CSS};
use super::{
    status_chip_class, SessionDetailView, LOGS_WS_HEARTBEAT_MS, LOGS_WS_RECONNECT_MS,
    LOGS_WS_STALE_MS, LOG_CATEGORIES,
};

/// The "connect an editor" modal: same content as the agent card block, opened
/// from the Process tab so it does not take space above the chat.
pub(super) fn connect_editor_modal(agent: &str, session: &str) -> String {
    format!(
        r##"<dialog class="connect-editor-modal" id="connect-editor-dialog">
  <div class="connect-editor-body">
    <div class="connect-editor-head">
      <h2>Connect an editor</h2>
      <button type="button" class="link-btn" data-close-connect-editor>Close</button>
    </div>
    <p>Run this in a terminal, or open the link. Both set the runtime and add the agent to your editor.</p>
    <button type="button" class="link-btn" id="connect-editor-mint">Show command</button>
    <pre id="connect-editor-output" hidden></pre>
    <p class="connect-editor-note">Then start a thread in the editor and pick the entry rig added. A pinned session stays here for <code>rig acp --session</code>.</p>
    <p class="connect-editor-note"><a href="/agents/{agent_path}">Agent card</a>: image, secrets, and a connect command without a session.</p>
  </div>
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
          lines.push("");
          lines.push("rig acp --runtime " + runtime + " --agent " + agent + " --session " + session);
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
  </script>
</dialog>"##,
        agent_path = rig_core::core::url::encode_path_segment(agent),
        agent = html::script_json(agent),
        session = html::script_json(session),
    )
}

pub(super) fn render_detail_page(view: &SessionDetailView, token_state: &str) -> String {
    let valid = token_state == "valid";
    let live = matches!(view.status.as_str(), "creating" | "running" | "idle");
    let readonly = if live { "" } else { " readonly" };
    let chip = status_chip_class(&view.status);
    let categories: String = LOG_CATEGORIES
        .iter()
        .map(|category| {
            format!(
                r#"<button type="button" class="process-chip" data-category-chip="{category}" aria-pressed="true">{category}</button>"#
            )
        })
        .collect::<Vec<_>>()
        .join("\n    ");
    let failure = failure_line(view);
    let auth_banner = if valid {
        String::new()
    } else {
        r#"<p class="session-auth-hint">Set an API token in <button type="button" class="link-btn" data-open-settings>Settings</button> to open the chat and stream logs.</p>"#.to_string()
    };
    let stop = if view.can_stop && valid {
        stop_form(&view.name)
    } else {
        String::new()
    };
    let connect_button_mobile = if valid {
        r#"<button type="button" class="nav-link nav-tab connect-editor-open" data-open-connect-editor>Connect editor</button>"#
    } else {
        ""
    };
    let connect_button_inline = if valid {
        r#"<button type="button" class="tab-btn connect-editor-open" data-open-connect-editor>Connect editor</button>"#
    } else {
        ""
    };
    // The same tabs and Stop ride in the site bar's mobile menu, so a phone
    // keeps one hamburger. The inline copy is the desktop layout.
    let nav_actions = format!(
        r##"<div class="nav-session-actions">
      <div class="tabs nav-tabs" role="tablist">
        <button type="button" class="nav-link nav-tab" role="tab" data-tab="session" aria-selected="true">Session</button>
        <button type="button" class="nav-link nav-tab" role="tab" data-tab="process" aria-selected="false">Process</button>
        {connect_button_mobile}
      </div>
      {stop}
    </div>"##,
        connect_button_mobile = connect_button_mobile,
        stop = stop,
    );
    let body = format!(
        r##"  <header class="session-nav">
    <div class="session-nav-center">
      <img class="avatar avatar-sm" src="{avatar}" data-avatar-fallback="{avatar_fallback}" alt="" />
      <p class="session-id">{name}</p>
      <span id="session-status-chip" class="{chip}">{status}</span>
    </div>
    <div class="session-nav-actions" id="session-actions">
      <div class="tabs" role="tablist">
        <button type="button" class="tab-btn" role="tab" data-tab="session" aria-selected="true">Session</button>
        <button type="button" class="tab-btn" role="tab" data-tab="process" aria-selected="false">Process</button>
        {connect_button_inline}
      </div>
      {stop}
    </div>
  </header>
  {failure}
  {auth_banner}
  <div class="process-toolbar" id="process-toolbar" role="group" aria-label="Process categories">
    {categories}
  </div>
  <div class="session-stage">
    <slopkit-chat
      id="pane-session"
      class="log-pane active"
      theme="dark"
      flush
      role="tabpanel"
      data-stream="session"
      {readonly}
    ></slopkit-chat>
    <pre id="pane-process" class="log-pane" role="tabpanel" data-stream="process"></pre>
  </div>
  {connect_editor_modal}"##,
        avatar = view.avatar_src,
        avatar_fallback = view.avatar_fallback,
        name = esc(&view.name),
        status = esc(&view.status),
        readonly = readonly,
        failure = failure,
        auth_banner = auth_banner,
        connect_button_inline = connect_button_inline,
        connect_editor_modal = if valid {
            connect_editor_modal(&view.agent, &view.name)
        } else {
            String::new()
        },
        stop = stop,
    );
    let scripts = format!(
        "{}\n  {}",
        page_scripts(&process_script(view, valid)),
        chat_script(view, valid)
    );
    let title = format!("{} — SlopKit Rig", view.name);
    page_document(Page {
        title: &title,
        css: DETAIL_CSS,
        body_class: "session-page",
        navbar: site_navbar(None, &nav_actions),
        body,
        token_state,
        scripts,
    })
}

/// The reason a session failed, shown on the session page. A session that is
/// not `failed` renders nothing, so a stale error from an earlier attempt never
/// sticks to a healthy session.
fn failure_line(view: &SessionDetailView) -> String {
    if view.status != "failed" {
        return String::new();
    }
    let Some(error) = view.error.as_ref().filter(|error| !error.trim().is_empty()) else {
        return String::new();
    };
    format!(
        "<p class=\"session-error\" id=\"session-error\">{}</p>",
        esc(error)
    )
}

fn chat_script(view: &SessionDetailView, valid: bool) -> String {
    let session_id = html::script_json(&view.id);
    let agent = html::script_json(&view.agent);
    let uptime = html::script_json(&view.uptime);
    let image = html::script_json(&view.image_url);
    let status = html::script_json(&view.status);
    let valid = if valid { "true" } else { "false" };
    CHAT_SCRIPT
        .replace("__SESSION_ID__", &session_id)
        .replace("__AGENT__", &agent)
        .replace("__UPTIME__", &uptime)
        .replace("__IMAGE__", &image)
        .replace("__STATUS__", &status)
        .replace("__VALID__", valid)
}

fn process_script(view: &SessionDetailView, valid: bool) -> String {
    let ws = html::script_json(&view.logs_ws_path);
    let session_id = html::script_json(&view.id);
    let status = html::script_json(&view.status);
    let categories = serde_json::to_string(&LOG_CATEGORIES).unwrap_or_else(|_| "[]".into());
    PROCESS_SCRIPT
        .replace("__CATEGORIES__", &categories)
        .replace("__LOGS_WS__", &ws)
        .replace("__SESSION_ID__", &session_id)
        .replace("__STATUS__", &status)
        .replace("__VALID__", if valid { "true" } else { "false" })
        .replace("__HB__", &LOGS_WS_HEARTBEAT_MS.to_string())
        .replace("__STALE__", &LOGS_WS_STALE_MS.to_string())
        .replace("__RECONNECT__", &LOGS_WS_RECONNECT_MS.to_string())
}

// ---------------------------------------------------------------------------
// Page CSS. The `:root` tokens, the reset, and the navbar mark come from
// `rig_core::core::html`, so an edit there repaints every rig page.
// ---------------------------------------------------------------------------

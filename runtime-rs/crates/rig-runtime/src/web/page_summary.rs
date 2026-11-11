//! The session list page: the catalog of sessions with its status chips, the
//! start form, and the scripts that keep them live.

use rig_core::core::html::{esc, NavItem};
use rig_runtime_core::version::RUNTIME_VERSION;
use rig_runtime_core::web::StartAgentOption;

use super::script_start_agent::START_AGENT_SCRIPT;
use super::script_summary_refresh::SUMMARY_REFRESH_SCRIPT;
use super::shell::{document_head, page_scripts, settings_panel, site_navbar, stop_form};
use super::{agent_initials, status_chip_class, status_rank, SessionSummaryView};

pub(super) fn render_summary_page(
    sessions: &[SessionSummaryView],
    token_state: &str,
    agents: &[StartAgentOption],
    show_archived: bool,
) -> String {
    let body = if sessions.is_empty() {
        r#"<p class="empty">No agents running</p>"#.to_string()
    } else {
        let mut ordered: Vec<&SessionSummaryView> = sessions.iter().collect();
        ordered.sort_by_key(|session| status_rank(&session.status));
        let valid = token_state == "valid";
        let rows: String = ordered
            .iter()
            .map(|session| session_row(session, valid))
            .collect();
        format!(r#"<ul class="catalog-list">{rows}</ul>"#)
    };
    let list = format!(r#"<div id="session-list">{body}</div>"#);
    let archived_link = if show_archived {
        r#"<a class="chip" href="/">Hide archived</a>"#.to_string()
    } else {
        r#"<a class="chip" href="/?archived=1">Show archived</a>"#.to_string()
    };
    format!(
        r##"{head}
<body>
  {navbar}
  <div class="page-shell">
    <div class="hero-row">
      <div class="hero">
        <h1 class="hero-title">Sessions on this host</h1>
        <p class="hero-lede">Creating, running, idle, and failed sessions on this runtime.</p>
        {archived_link}
      </div>
      <div class="stats-row" id="stats-row">
        <vk-stat title="Sessions" value="{count}" variant="outlined"></vk-stat>
        <vk-stat title="Version" value="{version}" variant="outlined"></vk-stat>
      </div>
    </div>
    {start_form}
    {list}
    <footer class="site-footer">rig-runtime {version}</footer>
  </div>
  {settings}
  {scripts}
</body>
</html>
"##,
        head = document_head("SlopKit Rig runtime", ""),
        navbar = site_navbar(Some(NavItem::Sessions), ""),
        count = sessions.len(),
        version = esc(RUNTIME_VERSION),
        start_form = start_form(token_state, agents),
        archived_link = archived_link,
        settings = settings_panel(token_state),
        scripts = page_scripts(&format!(
            "{}{}",
            start_agent_script(),
            SUMMARY_REFRESH_SCRIPT
        )),
    )
}

fn session_row(session: &SessionSummaryView, token_valid: bool) -> String {
    let chip = status_chip_class(&session.status);
    let progress = session
        .progress
        .as_ref()
        .map(|p| format!("<span>{}</span>", esc(p)))
        .unwrap_or_default();
    let stop = if session.can_stop && token_valid {
        stop_form(&session.name)
    } else {
        String::new()
    };
    let error = session
        .error
        .as_ref()
        .filter(|error| !error.trim().is_empty())
        .map(|error| {
            format!(
                "<p class=\"session-error-inline\" title=\"{}\">{}</p>",
                esc(error),
                esc(error)
            )
        })
        .unwrap_or_default();
    format!(
        r##"<li class="catalog-row">
    <img class="avatar" src="{avatar}" alt="{name}" data-avatar-fallback="{avatar_fallback}" />
    <div class="catalog-row-body">
      <h3><a class="row-link" href="/sessions/{name_url}">{name}</a></h3>
      <p class="image-ref">{image_html}</p>
      <p class="catalog-meta">
        {progress}
        <span>uptime {uptime}</span>
        <span>root {root}</span>
        <span>home {home}</span>
        <span>memory {memory}</span>
      </p>
      {error}
    </div>
    <div class="catalog-aside">
      <span class="{chip}">{status}</span>
      <div class="aside-actions">
        <a class="logs-btn" href="/sessions/{name_url}" aria-label="Open session {name}">Open</a>
        {stop}
      </div>
    </div>
  </li>"##,
        avatar = session.avatar_src,
        avatar_fallback = session.avatar_fallback,
        name = esc(&session.name),
        image_html = session.image_html,
        progress = progress,
        uptime = esc(&session.uptime),
        root = esc(&session.root),
        home = esc(&session.home),
        memory = esc(&session.memory),
        error = error,
        chip = chip,
        status = esc(&session.status),
        name_url = rig_core::core::url::encode_path_segment(&session.name),
    )
}

pub(super) fn start_form(token_state: &str, agents: &[StartAgentOption]) -> String {
    let disabled = if token_state == "valid" {
        ""
    } else {
        " disabled"
    };
    let options: Vec<serde_json::Value> = agents
        .iter()
        .map(|agent| {
            serde_json::json!({
                "value": agent.image,
                "label": agent.name,
                "hint": agent_hint(agent),
                "initials": agent_initials(&agent.name),
            })
        })
        .collect();
    let options_json = serde_json::to_string(&options).unwrap_or_else(|_| "[]".to_string());
    let agent_options: Vec<serde_json::Value> = agents
        .iter()
        .map(|agent| {
            serde_json::json!({
                "name": agent.name,
                "tag": agent.tag,
                "image": agent.image,
                "avatarSrc": agent.avatar_src,
                "description": agent.description,
                "pulled": agent.pulled,
                "secrets": agent.secrets.iter().map(|secret| serde_json::json!({
                    "name": secret.name,
                    "required": secret.required,
                    "description": secret.description,
                    "default": secret.default,
                    "secret": secret.secret,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let agent_options_json =
        serde_json::to_string(&agent_options).unwrap_or_else(|_| "[]".to_string());
    let face = match agents.first() {
        Some(first) => format!(
            "src=\"{}\" initials=\"{}\"",
            esc(&first.avatar_src),
            esc(&agent_initials(&first.name))
        ),
        None => "initials=\"?\"".to_string(),
    };
    let hint = if token_state == "valid" {
        String::new()
    } else {
        r#"<p class="start-hint">Set an API token in <button type="button" class="link-btn" data-open-settings>Settings</button> to start a session.</p>"#.to_string()
    };
    format!(
        r##"<form class="start-form" method="post" action="/sessions">
      <div class="start-head">
        <h2>Start a session</h2>
        <button type="submit" class="start-btn"{disabled}>Start</button>
      </div>
      {hint}
      <div class="start-fields">
        <div class="agent-field">
          <div class="agent-picker">
            <input type="hidden" id="start-agent" name="agent" required{disabled} />
            <vk-combobox
              id="start-agent-combo"
              label="Agent"
              placeholder="Filter or paste an image"
              options='{options}'
              {disabled_trim}
            ></vk-combobox>
            <div class="agent-picker-face is-empty" aria-hidden="true">
              <vk-avatar id="start-agent-avatar" size="lg" {face}></vk-avatar>
              <span class="agent-picker-copy">
                <span class="agent-picker-name" id="start-agent-name"></span>
                <vk-badge id="start-agent-tag" variant="outline"></vk-badge>
                <span class="agent-picker-note" id="start-agent-note"></span>
              </span>
            </div>
          </div>
          <p class="start-error" id="start-agent-error" role="alert" hidden></p>
          <script type="application/json" id="start-agent-options">{agent_options}</script>
        </div>
        <label for="start-prompt">Prompt
          <textarea id="start-prompt" name="prompt" rows="3" placeholder="Optional first message"{disabled}></textarea>
        </label>
        <label for="start-env">Environment
          <textarea id="start-env" name="env" rows="4" placeholder="KEY=value, one per line; filled from the agent when you pick one" spellcheck="false"{disabled}></textarea>
        </label>
      </div>
    </form>"##,
        disabled = disabled,
        disabled_trim = disabled.trim(),
        options = esc(&options_json),
        agent_options = agent_options_json.replace('<', "\\u003c"),
        face = face,
        hint = hint,
    )
}

/// The hint a combobox row shows: the tag, plus the pull marker when starting
/// this option will fetch the image first. This is the list surface of the
/// "will pull on start" marker — the combobox renders `hint` as its row text, so
/// the marker needs no reach into the element's shadow root.
fn agent_hint(agent: &StartAgentOption) -> String {
    if agent.pulled {
        format!("@{}", agent.tag)
    } else {
        format!("@{} · pulls on first start", agent.tag)
    }
}

/// The picker script. The "will pull on first start" marker reaches the user on
/// two surfaces, both inside this form rather than inside the combobox's shadow
/// root: the option `hint` the combobox renders as list text, and the face note
/// the `paintAgent` path fills for the selected row.
///
/// The combobox renders its option rows behind a shadow root — the
/// `vk-combobox::part(wrapper)` rule below and the `shadowRoot.querySelector`
/// call in this script both depend on that — so a light-DOM query for the rows
/// finds none. Marking them from here is not possible; the marker has to ride on
/// data the combobox is handed.
fn start_agent_script() -> String {
    START_AGENT_SCRIPT.to_string()
}

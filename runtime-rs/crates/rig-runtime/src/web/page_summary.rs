//! The session list page: the catalog of sessions with its status chips, the
//! start form, and the scripts that keep them live.

use rig_core::core::html::{esc, NavItem};
use rig_runtime_core::web::StartAgentOption;

use super::script_start_agent::START_AGENT_SCRIPT;
use super::script_summary_refresh::SUMMARY_REFRESH_SCRIPT;
use super::shell::{page_document, page_scripts, site_footer, site_navbar, stop_form, Page};
use super::{agent_initials, status_chip_class, status_rank, SessionSummaryView};

/// The stats double as the list filter. Each key is the `?filter=` value and
/// the `data-filter` the page script and the hiding CSS read; the statuses are
/// the row `data-status` values it shows. The "All" stat ahead of them is the
/// empty filter.
const FILTERS: [(&str, &str, &[&str]); 4] = [
    ("running", "Running", &["creating", "running"]),
    ("idle", "Idle", &["idle"]),
    ("failed", "Failed", &["failed"]),
    ("archived", "Archived", &["archived"]),
];

/// The filter a `?filter=` value names, or none (every session).
pub(super) fn summary_filter(value: Option<&str>) -> &'static str {
    FILTERS
        .iter()
        .find(|(key, _, _)| Some(*key) == value)
        .map(|(key, _, _)| *key)
        .unwrap_or("")
}

fn shown_by(filter: &str, status: &str) -> bool {
    match FILTERS.iter().find(|(key, _, _)| *key == filter) {
        Some((_, _, statuses)) => statuses.contains(&status),
        None => true,
    }
}

/// `sessions` holds every listed session, archived ones included; `filter` is
/// the one the page opens on (see [`summary_filter`]). All rows are rendered
/// and the filter only hides them, so a click on a stat filters without a
/// request and the 5 s refresh keeps the choice.
pub(super) fn render_summary_page(
    sessions: &[SessionSummaryView],
    token_state: &str,
    agents: &[StartAgentOption],
    filter: &str,
) -> String {
    let filter = summary_filter(Some(filter));
    let mut ordered: Vec<&SessionSummaryView> = sessions.iter().collect();
    ordered.sort_by_key(|session| status_rank(&session.status));
    let valid = token_state == "valid";
    let rows: String = ordered
        .iter()
        .map(|session| session_row(session, valid))
        .collect();
    let visible = sessions
        .iter()
        .filter(|session| shown_by(filter, &session.status))
        .count();
    let hidden = |shown: bool| if shown { "" } else { " hidden" };
    let list = format!(
        r#"<div id="session-list" data-filter="{filter}"><ul class="catalog-list">{rows}</ul><p class="empty" data-empty="all"{all_hidden}><strong>No sessions yet</strong>Start one with New session, or from a terminal: <code>rig session create --agent echo</code></p><p class="empty" data-empty="filter"{filter_hidden}><strong>No <span data-empty-label>{filter}</span> sessions</strong><button type="button" class="link-btn" data-clear-filter>Show all sessions</button></p></div>"#,
        all_hidden = hidden(filter.is_empty() && visible == 0),
        filter_hidden = hidden(!filter.is_empty() && visible == 0),
    );
    let all = format!(
        r#"<button type="button" class="stat{zero}" data-filter="" data-count="{n}" aria-pressed="{pressed}"><span class="stat-number">{n}</span><span class="stat-label">All</span></button>"#,
        n = sessions.len(),
        zero = if sessions.is_empty() { " is-zero" } else { "" },
        pressed = filter.is_empty(),
    );
    let stats = all + &FILTERS
        .iter()
        .map(|(key, label, statuses)| {
            let n = sessions
                .iter()
                .filter(|session| statuses.contains(&session.status.as_str()))
                .count();
            let class = match (n, *key) {
                (0, _) => "stat is-zero",
                (_, "failed") => "stat is-alert",
                _ => "stat",
            };
            let pressed = *key == filter;
            let disabled = if n == 0 && !pressed { " disabled" } else { "" };
            format!(
                r#"<button type="button" class="{class}" data-filter="{key}" data-count="{n}" aria-pressed="{pressed}"{disabled}><span class="stat-number">{n}</span><span class="stat-label">{label}</span></button>"#
            )
        })
        .collect::<String>();
    let has_sessions = sessions.iter().any(|s| s.status != "archived");
    let body = format!(
        r##"  <main class="page-shell sk-main" id="main">
    <div class="hero-row">
      <div class="hero">
        <h1 class="hero-title">Sessions on this host</h1>
        <p class="hero-lede">Creating, running, idle, and failed sessions on this runtime.</p>
      </div>
      <div class="stats-row" id="stats-row" role="group" aria-label="Filter sessions by status">{stats}</div>
    </div>
    <div class="list-head">
      <h2 class="list-title">Sessions</h2>
      <button type="button" class="new-session-btn" id="new-session" aria-controls="start-panel" aria-expanded="{expanded}"><span class="new-session-icon" aria-hidden="true"></span>New session</button>
    </div>
    {start_form}
    {list}
  </main>
  {footer}"##,
        start_form = start_form(token_state, agents, has_sessions),
        expanded = !has_sessions,
        footer = site_footer(),
    );
    page_document(Page {
        title: "SlopKit Rig runtime",
        css: "",
        body_class: "",
        navbar: site_navbar(Some(NavItem::Sessions), ""),
        body,
        token_state,
        scripts: page_scripts(&format!(
            "{}{}{}",
            start_agent_script(),
            SUMMARY_FILTER_SCRIPT,
            SUMMARY_REFRESH_SCRIPT
        )),
    })
}

/// Filters the list from the stats, and opens the start panel from New session
/// (remembering the choice). Hiding is CSS on `#session-list[data-filter]`, so
/// rows the refresh swaps in are hidden without this script; it keeps the
/// pressed stat, the empty notes and the URL in step, and the refresh calls it
/// after a swap.
const SUMMARY_FILTER_SCRIPT: &str = r##"
    const FILTER_STATUSES = { running: ["creating", "running"], idle: ["idle"], failed: ["failed"], archived: ["archived"] };
    let sessionFilter = document.getElementById("session-list")?.dataset.filter || "";
    function applySessionFilter() {
      const list = document.getElementById("session-list");
      if (!list) return;
      list.dataset.filter = sessionFilter;
      const statuses = FILTER_STATUSES[sessionFilter];
      const visible = [...list.querySelectorAll(".catalog-row")].filter((row) =>
        statuses ? statuses.includes(row.dataset.status) : true
      ).length;
      for (const stat of document.querySelectorAll("#stats-row .stat[data-filter]")) {
        const on = stat.dataset.filter === sessionFilter;
        stat.setAttribute("aria-pressed", String(on));
        stat.disabled = !on && stat.dataset.count === "0";
      }
      const all = list.querySelector('[data-empty="all"]');
      if (all) all.hidden = Boolean(sessionFilter) || visible > 0;
      const none = list.querySelector('[data-empty="filter"]');
      if (none) {
        none.hidden = !sessionFilter || visible > 0;
        const label = none.querySelector("[data-empty-label]");
        if (label) label.textContent = sessionFilter;
      }
    }
    function setSessionFilter(next) {
      sessionFilter = next;
      const url = new URL(location.href);
      url.searchParams.delete("archived");
      if (next) url.searchParams.set("filter", next);
      else url.searchParams.delete("filter");
      history.replaceState(null, "", url);
      applySessionFilter();
    }
    document.addEventListener("click", (event) => {
      const stat = event.target.closest?.("#stats-row .stat[data-filter]");
      if (stat) {
        setSessionFilter(stat.dataset.filter === sessionFilter ? "" : stat.dataset.filter);
        return;
      }
      if (event.target.closest?.("[data-clear-filter]")) setSessionFilter("");
    });
    const startPanel = document.getElementById("start-panel");
    const newSession = document.getElementById("new-session");
    function showStartPanel(open) {
      if (!startPanel || !newSession) return;
      startPanel.hidden = !open;
      newSession.setAttribute("aria-expanded", String(open));
    }
    try {
      const kept = localStorage.getItem("rig.startPanel");
      if (kept === "open" || kept === "closed") showStartPanel(kept === "open");
    } catch {}
    newSession?.addEventListener("click", () => {
      const open = startPanel?.hidden ?? false;
      showStartPanel(open);
      try { localStorage.setItem("rig.startPanel", open ? "open" : "closed"); } catch {}
      if (open) document.getElementById("start-agent-combo")?.focus?.();
    });
"##;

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
        r##"<li class="catalog-row" data-status="{status}">
    <img class="avatar" src="{avatar}" alt="{name}" data-avatar-fallback="{avatar_fallback}" />
    <div class="catalog-row-body">
      <h3><a class="row-link" href="/sessions/{name_url}">{name}</a></h3>
      <p class="image-ref">{image_html}</p>
      <p class="catalog-meta">
        {progress}
        <span><span class="meta-k">uptime</span>{uptime}</span>
        <span><span class="meta-k">root</span>{root}</span>
        <span><span class="meta-k">home</span>{home}</span>
        <span><span class="meta-k">memory</span>{memory}</span>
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

/// The form sits in a panel the New session button opens. Until the viewer
/// toggles it, the panel is open only when `has_sessions` is false, so an empty
/// host leads with it.
pub(super) fn start_form(
    token_state: &str,
    agents: &[StartAgentOption],
    has_sessions: bool,
) -> String {
    // The administrative token and a token that only starts sessions both
    // use the form.
    let may_start = matches!(token_state, "valid" | "creator");
    let disabled = if may_start { "" } else { " disabled" };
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
    let hint = if may_start {
        String::new()
    } else {
        r#"<p class="start-hint">Set an API token in <button type="button" class="link-btn" data-open-settings>Settings</button> to start a session.</p>"#.to_string()
    };
    format!(
        r##"<section class="start-panel" id="start-panel" aria-label="Start a session"{hidden}>
      <form class="start-form" method="post" action="/sessions">
      <div class="start-body">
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
      <div class="start-foot">
        <pre class="start-cmd" id="start-cmd" aria-label="The same session from a terminal"><span class="prompt">$ </span>rig session create <span class="flag">--agent</span> <span id="start-cmd-agent">&lt;agent&gt;</span><span id="start-cmd-prompt"></span></pre>
        <button type="submit" class="start-btn"{disabled}>Start</button>
      </div>
      </div>
    </form>
    </section>"##,
        disabled = disabled,
        disabled_trim = disabled.trim(),
        options = esc(&options_json),
        agent_options = agent_options_json.replace('<', "\\u003c"),
        face = face,
        hint = hint,
        hidden = if has_sessions { " hidden" } else { "" },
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

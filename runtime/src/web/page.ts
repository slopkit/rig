import { RUNTIME_VERSION } from "../version.ts";
import { LOG_CATEGORIES } from "../session-logs.ts";
import {
  LOGS_WS_HEARTBEAT_MS,
  LOGS_WS_RECONNECT_MS,
  LOGS_WS_STALE_MS,
} from "./logs-ws-client.ts";
import {
  agentInitials,
  type StartAgentOption,
} from "./start-agents.ts";

const RIG_LIME = "#84cc16";
const RIG_LIME_DEEP = "#4d7c0f";

export type TokenState = "missing" | "invalid" | "valid";

export type SessionSummaryView = {
  name: string;
  status: string;
  progress?: string;
  avatarSrc: string;
  imageHtml: string;
  uptime: string;
  home: string;
  root: string;
  memory: string;
  canStop?: boolean;
  stopEnabled?: boolean;
};

const RIG_MARK = `<svg viewBox="0 0 80 80" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
  <rect width="80" height="80" rx="20" fill="url(#rig-nav)"/>
  <rect x="38" y="16" width="4" height="48" rx="1.5" fill="#fff"/>
  <rect x="20" y="24" width="40" height="3.5" rx="1.75" fill="#fff" fill-opacity="0.95"/>
  <rect x="24" y="36" width="32" height="3.5" rx="1.75" fill="#fff" fill-opacity="0.8"/>
  <rect x="28" y="48" width="24" height="3.5" rx="1.75" fill="#fff" fill-opacity="0.65"/>
  <rect x="16" y="62" width="48" height="6" rx="2" fill="#fff" fill-opacity="0.92"/>
  <defs>
    <linearGradient id="rig-nav" x1="12" y1="10" x2="68" y2="70" gradientUnits="userSpaceOnUse">
      <stop stop-color="${RIG_LIME}"/>
      <stop offset="1" stop-color="${RIG_LIME_DEEP}"/>
    </linearGradient>
  </defs>
</svg>`;

const CSS = `
:root {
  --font-display: "Bricolage Grotesque", ui-sans-serif, system-ui, sans-serif;
  --rig-primary: ${RIG_LIME};
  --rig-secondary: ${RIG_LIME_DEEP};
  --page-bg: #0a0c10;
  --text: #e8e8ec;
  --text-muted: #8b92a0;
  --surface: #12151c;
  --surface-border: #252a36;
  --surface-divider: #1e232d;
  --vk-color-primary: var(--rig-primary);
  --vk-color-primary-hover: #a3e635;
  --vk-color-accent: var(--rig-secondary);
  --vk-gradient-brand-end: var(--rig-secondary);
  --vk-navbar-max-width: 80rem;
  color-scheme: dark;
}
*, *::before, *::after { box-sizing: border-box; }
html, body { margin: 0; min-height: 100vh; }
body {
  font-family: ui-sans-serif, system-ui, sans-serif;
  font-size: 1rem;
  line-height: 1.5;
  color: var(--text);
  background:
    radial-gradient(ellipse 80% 45% at 50% -5%, color-mix(in srgb, var(--rig-primary) 18%, transparent), transparent),
    var(--page-bg);
}
a { color: var(--rig-primary); text-decoration: none; }
a:hover { text-decoration: underline; }
.brand-slot {
  display: inline-flex;
  align-items: center;
  gap: 0.7rem;
  font-family: var(--font-display);
  font-weight: 800;
  letter-spacing: -0.04em;
}
.brand-slot svg {
  width: 2.1rem;
  height: 2.1rem;
  display: block;
  filter: drop-shadow(0 8px 18px color-mix(in srgb, var(--rig-primary) 35%, transparent));
}
.nav-link {
  appearance: none;
  font: inherit;
  background: none;
  border: 0;
  color: var(--text-muted);
  text-decoration: none;
  font-weight: 600;
  font-size: 0.92rem;
  padding: 0.35rem 0.55rem;
  cursor: pointer;
}
.nav-link:hover,
.nav-link[aria-current="page"] {
  color: var(--text);
  text-decoration: none;
}
.nav-link[aria-current="page"] { color: var(--rig-primary); }
.page-shell {
  width: 100%;
  max-width: 80rem;
  margin: 0 auto;
  padding: 1.5rem 1.5rem 4rem;
}
.hero { margin-bottom: 1.25rem; }
.hero-title {
  margin: 0 0 0.75rem;
  font-family: var(--font-display);
  font-size: clamp(1.5rem, 2.2vw + 0.75rem, 2.25rem);
  font-weight: 700;
  letter-spacing: -0.03em;
  line-height: 1.15;
}
.hero-lede { margin: 0; max-width: 40rem; font-size: 1.125rem; color: var(--text-muted); }
.stats-row {
  display: grid;
  grid-template-columns: repeat(2, 1fr);
  gap: 1rem;
  margin: 1.5rem 0 2rem;
}
@media (min-width: 768px) {
  .stats-row { grid-template-columns: repeat(2, minmax(0, 16rem)); }
}
.catalog-list { display: flex; flex-direction: column; gap: 0.75rem; margin: 0; padding: 0; list-style: none; }
.catalog-row {
  display: grid;
  grid-template-columns: auto 1fr;
  gap: 0.9rem 1.1rem;
  padding: 1.1rem 1.2rem;
  border-radius: 1rem;
  border: 1px solid var(--surface-border);
  background: var(--surface);
  color: inherit;
}
.catalog-row-body { min-width: 0; }
.catalog-row-body h3 {
  margin: 0 0 0.25rem;
  font-family: var(--font-display);
  font-size: 1.25rem;
  font-weight: 700;
  letter-spacing: -0.03em;
  color: var(--rig-primary);
}
.image-ref {
  margin: 0;
  font-family: "Geist Mono", ui-monospace, monospace;
  font-size: 0.8rem;
  color: var(--text-muted);
  word-break: break-all;
}
.catalog-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 0.35rem 0.85rem;
  margin: 0.55rem 0 0;
  font-size: 0.8rem;
  color: var(--text-muted);
  font-variant-numeric: tabular-nums;
}
.catalog-aside {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 0.5rem;
}
@media (min-width: 768px) {
  .catalog-row { grid-template-columns: auto 1fr auto; align-items: center; }
}
.stop-form { margin: 0; }
.stop-btn {
  appearance: none;
  font: inherit;
  font-size: 13px;
  font-weight: 600;
  padding: 6px 12px;
  border-radius: 999px;
  border: 1px solid color-mix(in srgb, #f87171 35%, var(--surface-border));
  background: color-mix(in srgb, #f87171 10%, transparent);
  color: #fca5a5;
  cursor: pointer;
}
.stop-btn:disabled {
  cursor: not-allowed;
  opacity: 0.4;
}
.logs-btn {
  appearance: none;
  display: inline-block;
  font: inherit;
  font-size: 13px;
  font-weight: 600;
  padding: 6px 12px;
  border-radius: 999px;
  border: 1px solid color-mix(in srgb, var(--rig-primary) 35%, var(--surface-border));
  background: color-mix(in srgb, var(--rig-primary) 10%, transparent);
  color: var(--rig-primary);
  text-decoration: none;
  cursor: pointer;
}
.logs-btn:hover { text-decoration: none; filter: brightness(1.08); }
.aside-actions { display: flex; flex-wrap: wrap; gap: 0.4rem; justify-content: flex-end; }
.start-form {
  display: grid;
  gap: 0.75rem;
  margin: 0 0 1.5rem;
  padding: 1.1rem 1.2rem;
  border-radius: 1rem;
  border: 1px solid var(--surface-border);
  background: var(--surface);
}
.start-form h2 {
  margin: 0;
  font-family: var(--font-display);
  font-size: 1.05rem;
  font-weight: 700;
  letter-spacing: -0.03em;
}
.start-fields {
  display: grid;
  gap: 0.7rem;
}
@media (min-width: 768px) {
  .start-fields { grid-template-columns: minmax(16rem, 22rem) 1fr auto; align-items: stretch; }
}
.start-form label,
.prompt-form label {
  display: flex;
  flex-direction: column;
  gap: 0.3rem;
  font-size: 0.8rem;
  color: var(--text-muted);
}
.start-form input,
.start-form textarea,
.prompt-form textarea {
  font: inherit;
  padding: 0.5rem 0.7rem;
  border-radius: 0.65rem;
  border: 1px solid var(--surface-border);
  background: #0e1016;
  color: var(--text);
}
.start-form textarea,
.prompt-form textarea { min-height: 4.5rem; resize: vertical; }
.agent-field { min-width: 0; }
.agent-picker {
  position: relative;
  min-height: 4.5rem;
}
.agent-picker vk-combobox {
  display: block;
  min-height: 4.5rem;
}
.agent-picker vk-combobox::part(wrapper) {
  min-height: 4.5rem;
  align-items: stretch;
  padding: 0.35rem 0.35rem 0.35rem 0.55rem;
  border-radius: 0.65rem;
  background: #0e1016;
}
.agent-picker-face {
  pointer-events: none;
  position: absolute;
  inset: 1px 2.5rem 1px 1px;
  display: flex;
  align-items: center;
  gap: 0.7rem;
  padding: 0.35rem 0.45rem;
  border-radius: 0.55rem;
}
.agent-picker-face.is-empty { display: none; }
.agent-picker vk-combobox[open] ~ .agent-picker-face { display: none; }
.agent-picker-copy {
  display: flex;
  flex-direction: column;
  gap: 0.15rem;
  min-width: 0;
}
.agent-picker-name {
  font-size: 0.95rem;
  font-weight: 650;
  color: var(--text);
  letter-spacing: -0.02em;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.start-btn,
.prompt-btn {
  appearance: none;
  font: inherit;
  font-size: 13px;
  font-weight: 600;
  padding: 6px 12px;
  border-radius: 999px;
  border: 1px solid color-mix(in srgb, var(--rig-primary) 35%, var(--surface-border));
  background: color-mix(in srgb, var(--rig-primary) 10%, transparent);
  color: var(--rig-primary);
  cursor: pointer;
  align-self: end;
}
.start-btn:disabled,
.prompt-btn:disabled {
  cursor: not-allowed;
  opacity: 0.4;
}
.token-status { margin: 0 0 0.75rem; font-size: 0.9rem; color: var(--text-muted); }
.token-form {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-end;
  gap: 0.6rem 0.75rem;
  margin: 0;
}
.token-form label {
  display: flex;
  flex-direction: column;
  gap: 0.3rem;
  font-size: 0.8rem;
  color: var(--text-muted);
  min-width: min(100%, 18rem);
  flex: 1;
}
.token-form input {
  font: inherit;
  padding: 0.5rem 0.7rem;
  border-radius: 0.65rem;
  border: 1px solid var(--surface-border);
  background: #0e1016;
  color: var(--text);
}
.avatar {
  width: 3.5rem; height: 3.5rem; border-radius: 0.9rem; object-fit: cover;
  border: 1px solid var(--surface-border); background: #0e1016; flex-shrink: 0;
}
.avatar-sm { width: 1.75rem; height: 1.75rem; border-radius: 0.45rem; }
.chip {
  display: inline-flex; align-items: center;
  padding: 6px 10px; border-radius: 999px;
  border: 1px solid color-mix(in srgb, var(--rig-primary) 22%, var(--surface-border));
  background: color-mix(in srgb, var(--rig-primary) 6%, transparent);
  font-size: 13px; font-weight: 600; color: var(--rig-primary);
}
.chip-creating {
  border-color: color-mix(in srgb, #fbbf24 40%, var(--surface-border));
  background: color-mix(in srgb, #fbbf24 10%, transparent);
  color: #fbbf24;
}
.empty {
  margin: 0;
  padding: 1.5rem 1.2rem;
  border-radius: 1rem;
  border: 1px dashed var(--surface-border);
  color: var(--text-muted);
}
.site-footer {
  margin-top: 3rem;
  padding-top: 1.5rem;
  border-top: 1px solid var(--surface-divider);
  color: var(--text-muted);
  font-size: 0.875rem;
}
`;

const DETAIL_CSS = `
body.session-page {
  display: flex;
  flex-direction: column;
  height: 100vh;
  min-height: 100vh;
  overflow: hidden;
  background: var(--page-bg);
}
.session-chrome {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.45rem 0.85rem;
  padding: 0.4rem 1rem;
  border-bottom: 1px solid var(--surface-border);
  background: var(--surface);
}
.session-chrome vk-breadcrumb { min-width: 0; }
.session-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.45rem 0.75rem;
  min-width: 0;
  flex: 1;
}
.session-id {
  margin: 0;
  font-family: var(--font-display);
  font-size: 0.95rem;
  font-weight: 700;
  letter-spacing: -0.03em;
}
.session-meta {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.35rem 0.7rem;
  font-size: 0.75rem;
  color: var(--text-muted);
  font-variant-numeric: tabular-nums;
}
.session-meta .image-ref { font-size: 0.75rem; }
.tabs { display: flex; gap: 0.35rem; margin-left: auto; }
.tab-btn {
  appearance: none; font: inherit; font-size: 0.8rem; font-weight: 600;
  padding: 0.28rem 0.7rem; border-radius: 999px; cursor: pointer;
  border: 1px solid var(--surface-border); background: transparent; color: var(--text-muted);
}
.tab-btn[aria-selected="true"] {
  border-color: color-mix(in srgb, var(--rig-primary) 40%, var(--surface-border));
  background: color-mix(in srgb, var(--rig-primary) 12%, transparent);
  color: var(--rig-primary);
}
.session-stage {
  flex: 1;
  min-height: 0;
  position: relative;
}
.log-pane {
  display: none; margin: 0; padding: 0.75rem 1rem;
  position: absolute; inset: 0;
  overflow: auto; border: 0; border-radius: 0;
  background: #0e1016; font-family: "Geist Mono", ui-monospace, monospace;
  font-size: 0.8rem; line-height: 1.45; white-space: pre-wrap; word-break: break-word;
  color: var(--text);
}
.log-pane.active { display: block; }
.log-frame-time { color: var(--text-muted); }
.log-frame-cat { display: none; color: var(--rig-primary); font-weight: 600; }
.log-pane.multi-category .log-frame-cat { display: inline; }
.process-toolbar {
  display: none;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.35rem;
  padding: 0.4rem 1rem;
  border-bottom: 1px solid var(--surface-divider);
  background: #0e1016;
}
.process-toolbar.active { display: flex; }
.process-chip {
  appearance: none; font: inherit; font-size: 0.7rem; font-weight: 600;
  padding: 0.15rem 0.55rem; border-radius: 999px; cursor: pointer;
  border: 1px solid var(--surface-border); background: transparent;
  color: var(--text-muted);
}
.process-chip[aria-pressed="true"] {
  border-color: color-mix(in srgb, var(--rig-primary) 40%, var(--surface-border));
  background: color-mix(in srgb, var(--rig-primary) 12%, transparent);
  color: var(--rig-primary);
}
iframe.log-pane {
  width: 100%;
  height: 100%;
  padding: 0;
  background: #0e1016;
}
.session-stage > slopkit-chat.log-pane { min-height: 0; height: 100%; }
.log-line-err { color: #fca5a5; }
.stream-status {
  margin: 0;
  font-size: 0.75rem;
  color: var(--text-muted);
  white-space: nowrap;
}
.prompt-bar {
  display: flex;
  flex-direction: column;
  flex-shrink: 0;
  gap: 0.35rem;
  padding: 0.55rem 1rem 0.7rem;
  border-top: 1px solid var(--surface-border);
  background: var(--surface);
}
.prompt-form {
  display: flex;
  gap: 0.6rem;
  align-items: flex-end;
  width: 100%;
  margin: 0;
}
.prompt-form label { flex: 1; min-width: 0; }
.prompt-form textarea { min-height: 2.6rem; }
.prompt-hint {
  margin: 0;
  font-size: 0.75rem;
  color: var(--text-muted);
  white-space: nowrap;
}
`;

function documentHead(opts: { title: string; refresh?: boolean; extraCss?: string }): string {
  const refresh = opts.refresh
    ? `<meta http-equiv="refresh" content="15" />`
    : "";
  return `<!DOCTYPE html>
<html lang="en" data-vk-theme="dark">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  ${refresh}
  <title>${escapeHtml(opts.title)}</title>
  <link rel="preconnect" href="https://fonts.googleapis.com" />
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
  <link href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:opsz,wght@12..96,400..800&family=Geist+Mono:wght@400..600&display=swap" rel="stylesheet" />
  <link rel="stylesheet" href="https://ui.slopkit.dev/slopkit-ui.css" />
  <script type="importmap">{"imports":{"@slopkit/":"https://ui.slopkit.dev/"}}</script>
  <style>${CSS}${opts.extraCss ?? ""}</style>
</head>`;
}

function siteNavbar(current: "sessions" | "session"): string {
  const sessionsCurrent =
    current === "sessions" ? ` aria-current="page"` : "";
  return `<vk-navbar sticky brand-href="/">
    <span slot="brand" class="brand-slot">
      ${RIG_MARK}
      Rig
    </span>
    <a class="nav-link" href="/"${sessionsCurrent}>Sessions</a>
    <button type="button" class="nav-link" data-open-settings>Settings</button>
  </vk-navbar>`;
}

function crumbLabel(value: string): string {
  return value.replace(/[|,]/g, " ").trim() || "session";
}

export function renderSummaryPage(
  sessions: SessionSummaryView[],
  tokenState: TokenState = "missing",
  startAgents: StartAgentOption[] = [],
): string {
  const body = sessions.length
    ? `<ul class="catalog-list">${sessions.map(sessionRow).join("")}</ul>`
    : `<p class="empty">No agents running</p>`;
  return `${documentHead({ title: "SlopKit Rig runtime", refresh: true })}
<body>
  ${siteNavbar("sessions")}
  <div class="page-shell">
    <div class="hero">
      <h1 class="hero-title">Sessions on this host</h1>
      <p class="hero-lede">Creating, running, and idle agents on this runtime.</p>
    </div>
    <div class="stats-row">
      <vk-stat title="Agents" value="${String(sessions.length)}" variant="outlined"></vk-stat>
      <vk-stat title="Version" value="${escapeHtml(RUNTIME_VERSION)}" variant="outlined"></vk-stat>
    </div>
    ${startForm(tokenState, startAgents)}
    ${body}
    <footer class="site-footer">rig-runtime ${escapeHtml(RUNTIME_VERSION)}</footer>
  </div>
  ${settingsPanel(tokenState)}
  ${pageScripts(startAgentScript())}
</body>
</html>
`;
}

function sessionRow(session: SessionSummaryView): string {
  return `<li class="catalog-row">
    <img class="avatar" src="${escapeHtml(session.avatarSrc)}" alt="${escapeHtml(session.name)}" />
    <div class="catalog-row-body">
      <h3>${escapeHtml(session.name)}</h3>
      <p class="image-ref">${session.imageHtml}</p>
      <p class="catalog-meta">
        ${session.progress ? `<span>${escapeHtml(session.progress)}</span>` : ""}
        <span>uptime ${escapeHtml(session.uptime)}</span>
        <span>root ${escapeHtml(session.root)}</span>
        <span>home ${escapeHtml(session.home)}</span>
        <span>memory ${escapeHtml(session.memory)}</span>
      </p>
    </div>
    <div class="catalog-aside">
      <span class="chip${session.status === "creating" ? " chip-creating" : ""}">${escapeHtml(session.status)}</span>
      <div class="aside-actions">
        <a class="logs-btn" href="/sessions/${encodeURIComponent(session.name)}">Logs</a>
        ${session.canStop ? stopForm(session) : ""}
      </div>
    </div>
  </li>`;
}

function settingsPanel(tokenState: TokenState): string {
  const status =
    tokenState === "valid"
      ? "Token saved."
      : tokenState === "invalid"
        ? "Token is invalid."
        : "Enter an API token to start and stop agents.";
  const open = tokenState === "invalid" ? " open" : "";
  return `<vk-modal id="settings"${open}>
    <span slot="title">Settings</span>
    <p class="token-status">${status}</p>
    <form class="token-form" method="post" action="/settings/token">
      <label for="api-token">API token
        <input id="api-token" type="password" name="token" autocomplete="off" />
      </label>
      <vk-button type="submit" variant="primary">Save</vk-button>
    </form>
  </vk-modal>`;
}

function startForm(tokenState: TokenState, agents: StartAgentOption[]): string {
  const disabled = tokenState === "valid" ? "" : " disabled";
  const options = JSON.stringify(
    agents.map((agent) => ({
      value: agent.image,
      label: agent.name,
      hint: `@${agent.tag}`,
      initials: agentInitials(agent.name),
    })),
  );
  const first = agents[0];
  return `<form class="start-form" method="post" action="/sessions">
      <h2>Start a session</h2>
      <div class="start-fields">
        <div class="agent-field">
          <label for="start-agent-combo">Agent</label>
          <div class="agent-picker">
            <input type="hidden" id="start-agent" name="agent" required${disabled} />
            <vk-combobox
              id="start-agent-combo"
              placeholder="Filter or paste an image"
              options='${escapeHtml(options)}'
              ${disabled.trim()}
            ></vk-combobox>
            <div class="agent-picker-face is-empty" aria-hidden="true">
              <vk-avatar id="start-agent-avatar" size="lg"${first ? ` src="${escapeHtml(first.avatarSrc)}" initials="${escapeHtml(agentInitials(first.name))}"` : ` initials="?"`}></vk-avatar>
              <span class="agent-picker-copy">
                <span class="agent-picker-name" id="start-agent-name"></span>
                <vk-badge id="start-agent-tag" variant="outline"></vk-badge>
              </span>
            </div>
          </div>
          <script type="application/json" id="start-agent-options">${JSON.stringify(agents).replace(/</g, "\\u003c")}</script>
        </div>
        <label for="start-prompt">Prompt
          <textarea id="start-prompt" name="prompt" rows="3" placeholder="Optional first message"${disabled}></textarea>
        </label>
        <button type="submit" class="start-btn"${disabled}>Start</button>
      </div>
    </form>`;
}

function startAgentScript(): string {
  return `
    const agentCombo = document.getElementById("start-agent-combo");
    const agentField = document.getElementById("start-agent");
    const agentFace = document.querySelector(".agent-picker-face");
    const agentAvatar = document.getElementById("start-agent-avatar");
    const agentName = document.getElementById("start-agent-name");
    const agentTag = document.getElementById("start-agent-tag");
    const agentOptions = JSON.parse(document.getElementById("start-agent-options")?.textContent || "[]");
    function parseAgentRef(image) {
      try {
        const path = new URL(image).pathname.split("/").pop() || image;
        const at = path.lastIndexOf("@");
        if (at > 0) return { name: path.slice(0, at), tag: path.slice(at + 1) };
        return { name: path, tag: "" };
      } catch {
        const at = image.lastIndexOf("@");
        if (at > 0) return { name: image.slice(0, at), tag: image.slice(at + 1) };
        return { name: image, tag: "" };
      }
    }
    function paintAgent(image) {
      if (!agentField) return;
      agentField.value = image || "";
      if (!image) {
        agentFace?.classList.add("is-empty");
        return;
      }
      const hit = agentOptions.find((a) => a.image === image);
      const parsed = parseAgentRef(image);
      const name = hit?.name || parsed.name;
      const tag = hit?.tag || parsed.tag;
      const avatar = hit?.avatarSrc || ("/avatars/" + encodeURIComponent(name) + ".svg");
      agentFace?.classList.remove("is-empty");
      if (agentAvatar) {
        agentAvatar.setAttribute("src", avatar);
        agentAvatar.setAttribute("initials", (name || "?").slice(0, 2).toUpperCase());
      }
      if (agentName) agentName.textContent = name;
      if (agentTag) {
        agentTag.textContent = tag ? "@" + tag : "";
        agentTag.hidden = !tag;
      }
    }
    function commitTyped(raw) {
      const value = (raw || "").trim();
      if (!value) return;
      const hit = agentOptions.find((a) => a.image === value || a.name === value || a.name + "@" + a.tag === value);
      paintAgent(hit ? hit.image : value);
      if (agentCombo && hit) agentCombo.setAttribute("value", hit.image);
    }
    agentCombo?.addEventListener("vk-change", (event) => {
      paintAgent(event.detail?.value || "");
    });
    const picker = document.querySelector(".agent-picker");
    picker?.addEventListener("paste", (event) => {
      const text = event.clipboardData?.getData("text")?.trim();
      if (!text) return;
      event.preventDefault();
      commitTyped(text);
      if (agentCombo) agentCombo.setAttribute("value", text);
    }, true);
    document.querySelector(".start-form")?.addEventListener("submit", () => {
      if (agentField?.value) return;
      const typed = agentCombo?.shadowRoot?.querySelector("input")?.value?.trim();
      if (typed && agentCombo?.hasAttribute("open")) commitTyped(typed);
    });
  `;
}

function stopForm(session: SessionSummaryView): string {
  const disabled = session.stopEnabled ? "" : " disabled";
  return `<form class="stop-form" method="post" action="/sessions/${encodeURIComponent(session.name)}/stop">
      <button type="submit" class="stop-btn"${disabled}>Stop</button>
    </form>`;
}

export type SessionDetailView = {
  name: string;
  id: string;
  status: string;
  progress?: string;
  agent: string;
  avatarSrc: string;
  imageHtml: string;
  uptime: string;
  logsWsPath: string;
  tokenState: TokenState;
  canPrompt?: boolean;
};

function transcriptFallbackHref(view: SessionDetailView): string {
  const qs = new URLSearchParams({
    ws: view.logsWsPath,
    status: view.status,
    name: view.name,
    token: view.tokenState,
  });
  if (view.progress) qs.set("progress", view.progress);
  return `/transcript?${qs.toString()}`;
}

function chatScript(view: SessionDetailView): string {
  return `<script type="module" id="chat-script">
  import "https://ui.slopkit.dev/chat/elements.js";
  import { webSocketSource } from "https://ui.slopkit.dev/chat/transport.js";
  const chat = document.getElementById("pane-session");
  const wsPath = ${JSON.stringify(`/v1/sessions/${encodeURIComponent(view.id)}/acp/ws?replay=1`)};
  const promptUrl = ${JSON.stringify(`/sessions/${encodeURIComponent(view.name)}/prompt`)};
  const stopUrl = ${JSON.stringify(`/sessions/${encodeURIComponent(view.name)}/stop`)};
  const valid = ${JSON.stringify(view.tokenState === "valid")};
  if (chat && valid) {
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    chat.connect(webSocketSource({ url: proto + "//" + location.host + wsPath }));
    chat.addEventListener("prompt", async (ev) => {
      const text = String(ev.detail?.text ?? "").trim();
      if (!text) return;
      await fetch(promptUrl, {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded", accept: "application/json" },
        body: new URLSearchParams({ prompt: text }),
      });
    });
    chat.addEventListener("stop", () => {
      void fetch(stopUrl, { method: "POST" });
    });
    chat.addEventListener("status", (ev) => {
      const el = document.getElementById("stream-status");
      if (!el) return;
      const map = { connecting: "Connecting…", open: "Streaming live.", closed: "Disconnected", error: "Stream error — check API token in Settings." };
      el.textContent = map[ev.detail?.status] ?? "";
    });
  }
</script>`;
}

function pageScripts(extra = ""): string {
  return `<script type="module">import '@slopkit/vk-all.js';</script>
  <script>
    const settings = document.getElementById("settings");
    document.querySelectorAll("[data-open-settings]").forEach((btn) => {
      btn.addEventListener("click", () => settings?.show());
    });
    ${extra}
  </script>`;
}

export function renderSessionDetailPage(view: SessionDetailView): string {
  const authHint =
    view.tokenState === "valid"
      ? "Streaming live."
      : "Set an API token in Settings to stream logs.";
  const crumbName = crumbLabel(view.name);
  const extra = `
    const processPane = document.getElementById("pane-process");
    const processToolbar = document.getElementById("process-toolbar");
    const CATEGORIES = ${JSON.stringify(LOG_CATEGORIES)};
    const selectedCategories = new Set(CATEGORIES);
    function selectTab(tab) {
      document.querySelectorAll("[data-tab]").forEach((b) => {
        b.setAttribute("aria-selected", b.getAttribute("data-tab") === tab ? "true" : "false");
      });
      document.querySelectorAll(".log-pane").forEach((pane) => {
        pane.classList.toggle("active", pane.getAttribute("data-stream") === tab);
      });
      processToolbar?.classList.toggle("active", tab === "process");
    }
    function applyHashTab() {
      selectTab(location.hash === "#process" ? "process" : "session");
    }
    document.querySelectorAll("[data-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const tab = btn.getAttribute("data-tab");
        selectTab(tab);
        history.replaceState(null, "", tab === "process" ? "#process" : location.pathname + location.search);
      });
    });
    applyHashTab();
    window.addEventListener("hashchange", applyHashTab);
    function frameTime(at) {
      const date = at ? new Date(at) : new Date();
      if (Number.isNaN(date.getTime())) return "--:--:--";
      const pad = (n) => String(n).padStart(2, "0");
      return pad(date.getHours()) + ":" + pad(date.getMinutes()) + ":" + pad(date.getSeconds());
    }
    function syncCategoryChips() {
      document.querySelectorAll("[data-category-chip]").forEach((chip) => {
        const on = selectedCategories.has(chip.getAttribute("data-category-chip"));
        chip.setAttribute("aria-pressed", on ? "true" : "false");
      });
      // The category label only earns its space once frames from more than one
      // category are on screen.
      processPane?.classList.toggle("multi-category", selectedCategories.size > 1);
    }
    function applyCategoryFilter() {
      processPane?.querySelectorAll("[data-category]").forEach((frame) => {
        frame.style.display = selectedCategories.has(frame.getAttribute("data-category")) ? "" : "none";
      });
    }
    document.querySelectorAll("[data-category-chip]").forEach((chip) => {
      chip.addEventListener("click", () => {
        const category = chip.getAttribute("data-category-chip");
        if (selectedCategories.has(category)) selectedCategories.delete(category);
        else selectedCategories.add(category);
        syncCategoryChips();
        applyCategoryFilter();
      });
    });
    syncCategoryChips();
    const statusEl = document.getElementById("stream-status");
    const wsPath = ${JSON.stringify(view.logsWsPath)};
    function appendProcess(frame) {
      if (!processPane || frame.stream !== "process") return;
      const category = frame.category || "runtime";
      const line = document.createElement("span");
      line.className = "log-frame";
      line.setAttribute("data-category", category);
      if (frame.channel === "stderr") line.classList.add("log-line-err");
      // One timestamp for the whole frame — not one per embedded newline.
      const at = document.createElement("span");
      at.className = "log-frame-time";
      at.textContent = frameTime(frame.at) + " ";
      const label = document.createElement("span");
      label.className = "log-frame-cat";
      label.textContent = category + " ";
      const text = document.createElement("span");
      text.textContent = frame.text;
      line.append(at, label, text);
      if (!selectedCategories.has(category)) line.style.display = "none";
      processPane.appendChild(line);
      processPane.scrollTop = processPane.scrollHeight;
    }
    const HEARTBEAT_MS = ${LOGS_WS_HEARTBEAT_MS};
    const STALE_MS = ${LOGS_WS_STALE_MS};
    const RECONNECT_MS = ${LOGS_WS_RECONNECT_MS};
    let stopped = false;
    let opened = false;
    let socket = null;
    let heartbeat;
    let stale;
    let reconnect;
    function clearTimers() {
      if (heartbeat !== undefined) clearInterval(heartbeat);
      if (stale !== undefined) clearTimeout(stale);
      if (reconnect !== undefined) clearTimeout(reconnect);
      heartbeat = stale = reconnect = undefined;
    }
    function detach() {
      if (!socket) return;
      socket.onopen = socket.onclose = socket.onerror = socket.onmessage = null;
      try { socket.close(); } catch {}
      socket = null;
    }
    function scheduleReconnect() {
      clearTimers();
      detach();
      if (stopped) return;
      if (statusEl) statusEl.textContent = "Disconnected — retrying…";
      reconnect = setTimeout(connect, RECONNECT_MS);
    }
    function armStale() {
      if (stale !== undefined) clearTimeout(stale);
      stale = setTimeout(scheduleReconnect, STALE_MS);
    }
    function connect() {
      clearTimers();
      detach();
      if (stopped) return;
      const proto = location.protocol === "https:" ? "wss:" : "ws:";
      opened = false;
      socket = new WebSocket(proto + "//" + location.host + wsPath);
      socket.onopen = () => {
        if (stopped) return;
        opened = true;
        if (statusEl) statusEl.textContent = "Streaming live.";
        heartbeat = setInterval(() => {
          try { socket.send(JSON.stringify({ type: "ping" })); } catch {}
        }, HEARTBEAT_MS);
        armStale();
      };
      socket.onclose = () => {
        if (stopped) return;
        if (!opened) {
          if (statusEl) statusEl.textContent = "Stream error — check API token in Settings.";
          return;
        }
        scheduleReconnect();
      };
      socket.onerror = () => {
        if (statusEl) statusEl.textContent = "Stream error — check API token in Settings.";
      };
      socket.onmessage = (ev) => {
        armStale();
        let msg;
        try { msg = JSON.parse(ev.data); } catch { return; }
        if (msg.type === "ping") {
          try { socket.send(JSON.stringify({ type: "pong" })); } catch {}
          return;
        }
        if (msg.type === "pong") return;
        if (msg.type === "backlog" && Array.isArray(msg.frames)) {
          for (const frame of msg.frames) appendProcess(frame);
        } else if (msg.type === "frame") {
          appendProcess(msg);
        }
      };
    }
    ${view.tokenState === "valid" ? "connect();" : ""}
  `;
  return `${documentHead({
    title: `${view.name} — SlopKit Rig`,
    extraCss: DETAIL_CSS,
    refresh: view.status === "creating",
  })}
<body class="session-page">
  ${siteNavbar("session")}
  <div class="session-chrome">
    <vk-breadcrumb items="Sessions|/, ${escapeHtml(crumbName)}"></vk-breadcrumb>
    <div class="session-bar">
      <img class="avatar avatar-sm" src="${escapeHtml(view.avatarSrc)}" alt="" />
      <p class="session-id">${escapeHtml(view.name)}</p>
      <p class="session-meta">
        <span class="chip${view.status === "creating" ? " chip-creating" : ""}">${escapeHtml(view.status)}</span>
        <span>id ${escapeHtml(view.id)}</span>
        <span>uptime ${escapeHtml(view.uptime)}</span>
        <span class="image-ref">${view.imageHtml}</span>
      </p>
      <div class="tabs" role="tablist">
        <button type="button" class="tab-btn" role="tab" data-tab="session" aria-selected="true">Session</button>
        <button type="button" class="tab-btn" role="tab" data-tab="process" aria-selected="false">Process</button>
      </div>
      <a class="plain-transcript" href="${escapeHtml(transcriptFallbackHref(view))}">Plain transcript</a>
      <p class="stream-status" id="stream-status">${escapeHtml(authHint)}</p>
    </div>
  </div>
  <div class="process-toolbar" id="process-toolbar" role="group" aria-label="Process categories">
    ${LOG_CATEGORIES.map(
      (category) =>
        `<button type="button" class="process-chip" data-category-chip="${category}" aria-pressed="true">${category}</button>`,
    ).join("\n    ")}
  </div>
  <div class="session-stage">
    <slopkit-chat
      id="pane-session"
      class="log-pane active"
      role="tabpanel"
      data-stream="session"
    ></slopkit-chat>
    <pre id="pane-process" class="log-pane" role="tabpanel" data-stream="process"></pre>
  </div>
  ${settingsPanel(view.tokenState)}
  ${pageScripts(extra)}
  ${chatScript(view)}
</body>
</html>
`;
}

function escapeHtml(value: string): string {
  return Bun.escapeHTML(value);
}

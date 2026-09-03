import { RUNTIME_VERSION } from "../version.ts";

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

const SK_MARK = `<span class="logo-mark" aria-hidden="true">
  <svg viewBox="0 0 96 96" fill="none" xmlns="http://www.w3.org/2000/svg">
    <rect width="96" height="96" rx="22" fill="url(#brand-grad)"/>
    <text x="48" y="50" text-anchor="middle" dominant-baseline="middle" fill="#fff" font-family="ui-sans-serif, system-ui, sans-serif" font-weight="800" font-size="38" letter-spacing="-0.08em">SK</text>
    <circle cx="32" cy="74" r="3.5" fill="${RIG_LIME}"/>
    <circle cx="48" cy="74" r="3.5" fill="#fff" fill-opacity="0.85"/>
    <circle cx="64" cy="74" r="3.5" fill="#a855f7"/>
    <defs>
      <linearGradient id="brand-grad" x1="14" y1="10" x2="82" y2="86" gradientUnits="userSpaceOnUse">
        <stop stop-color="${RIG_LIME}"/>
        <stop offset="1" stop-color="${RIG_LIME_DEEP}"/>
      </linearGradient>
    </defs>
  </svg>
</span>`;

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
.page-shell {
  width: 100%;
  max-width: 80rem;
  margin: 0 auto;
  padding: clamp(1.5rem, 4vw, 3rem) 1.5rem 4rem;
}
.site-header { padding: 0 0 clamp(1.5rem, 4vw, 2.5rem); }
.brand {
  display: flex;
  flex-direction: row;
  align-items: center;
  gap: clamp(1rem, 3vw, 1.75rem);
}
.logo-mark {
  flex-shrink: 0;
  width: clamp(4.5rem, 12vw, 6.5rem);
  height: clamp(4.5rem, 12vw, 6.5rem);
}
.logo-mark svg { width: 100%; height: 100%; display: block; filter: drop-shadow(0 12px 28px color-mix(in srgb, var(--rig-primary) 28%, transparent)); }
.brand-text { display: flex; flex-direction: column; gap: 0.35rem; min-width: 0; }
.logo-text {
  margin: 0;
  font-family: var(--font-display);
  font-size: clamp(2.5rem, 8vw, 4.5rem);
  font-weight: 800;
  letter-spacing: -0.045em;
  line-height: 0.95;
  background: linear-gradient(135deg, var(--rig-primary), var(--rig-secondary));
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}
.logo-tagline {
  margin: 0;
  font-size: clamp(1.05rem, 2.4vw, 1.5rem);
  font-weight: 500;
  letter-spacing: -0.02em;
  color: var(--text-muted);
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
.stop-btn, .save-btn {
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
.save-btn {
  border-color: color-mix(in srgb, var(--rig-primary) 22%, var(--surface-border));
  background: color-mix(in srgb, var(--rig-primary) 10%, transparent);
  color: var(--rig-primary);
}
.settings {
  margin: 0 0 2rem;
  padding: 1.1rem 1.2rem;
  border-radius: 1rem;
  border: 1px solid var(--surface-border);
  background: var(--surface);
}
.settings h3 {
  margin: 0 0 0.35rem;
  font-family: var(--font-display);
  font-size: 1.1rem;
  font-weight: 700;
  letter-spacing: -0.03em;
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

export function renderSummaryPage(
  sessions: SessionSummaryView[],
  tokenState: TokenState = "missing",
): string {
  const body = sessions.length
    ? `<ul class="catalog-list">${sessions.map(sessionRow).join("")}</ul>`
    : `<p class="empty">No agents running</p>`;
  return `<!DOCTYPE html>
<html lang="en" data-vk-theme="dark">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta http-equiv="refresh" content="15" />
  <title>SlopKit Rig runtime</title>
  <link rel="preconnect" href="https://fonts.googleapis.com" />
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
  <link href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:opsz,wght@12..96,400..800&family=Geist+Mono:wght@400..600&display=swap" rel="stylesheet" />
  <link rel="stylesheet" href="https://ui.slopkit.dev/slopkit-ui.css" />
  <script type="importmap">{"imports":{"@slopkit/":"https://ui.slopkit.dev/"}}</script>
  <style>${CSS}</style>
</head>
<body>
  <div class="page-shell">
    <header class="site-header">
      <div class="brand">
        ${SK_MARK}
        <div class="brand-text">
          <h1 class="logo-text">SlopKit</h1>
          <p class="logo-tagline">runtime</p>
        </div>
      </div>
    </header>
    <div class="hero">
      <h2 class="hero-title">Sessions on this host</h2>
      <p class="hero-lede">Creating, running, and idle agents on this supervisor.</p>
    </div>
    <div class="stats-row">
      <vk-stat title="Agents" value="${String(sessions.length)}" variant="outlined"></vk-stat>
      <vk-stat title="Version" value="${escapeHtml(RUNTIME_VERSION)}" variant="outlined"></vk-stat>
    </div>
    ${settingsPanel(tokenState)}
    ${body}
    <footer class="site-footer">rig-runtime ${escapeHtml(RUNTIME_VERSION)}</footer>
  </div>
  <script type="module">import '@slopkit/vk-all.js';</script>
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
      ${session.canStop ? stopForm(session) : ""}
    </div>
  </li>`;
}

function settingsPanel(tokenState: TokenState): string {
  const status =
    tokenState === "valid"
      ? "Token saved."
      : tokenState === "invalid"
        ? "Token is invalid."
        : "Enter an API token to stop agents.";
  return `<section class="settings" id="settings">
    <h3>Settings</h3>
    <p class="token-status">${status}</p>
    <form class="token-form" method="post" action="/settings/token">
      <label for="api-token">API token
        <input id="api-token" type="password" name="token" autocomplete="off" />
      </label>
      <button type="submit" class="save-btn">Save</button>
    </form>
  </section>`;
}

function stopForm(session: SessionSummaryView): string {
  const disabled = session.stopEnabled ? "" : " disabled";
  return `<form class="stop-form" method="post" action="/sessions/${encodeURIComponent(session.name)}/stop">
      <button type="submit" class="stop-btn"${disabled}>Stop</button>
    </form>`;
}

function escapeHtml(value: string): string {
  return Bun.escapeHTML(value);
}

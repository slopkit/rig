import type { ArtifactCard, RepoCatalog } from "./card.ts";
import { websiteUrl } from "./image-ref.ts";

/** Rig product color — unused in the SlopKit family (indigo, orange, cyan, emerald). */
export const RIG_LIME = "#84cc16";
export const RIG_LIME_DEEP = "#4d7c0f";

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
a { color: inherit; text-decoration: none; }
code, pre {
  font-family: "Geist Mono", ui-monospace, monospace;
  font-size: 0.88em;
}
pre {
  margin: 0;
  white-space: pre-wrap;
  word-break: break-all;
  background: #0e1016;
  padding: 12px 14px;
  border-radius: 12px;
  border: 1px solid var(--surface-border);
}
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
.hero { margin-bottom: 2rem; }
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
  grid-template-columns: repeat(3, 1fr);
  gap: 1rem;
  margin: 1.5rem 0 2rem;
}
.projects { display: grid; gap: 1.25rem; }
@media (min-width: 768px) {
  .projects { grid-template-columns: repeat(3, 1fr); }
}
.project-card {
  --card-primary: var(--rig-primary);
  --card-secondary: var(--rig-secondary);
  display: flex;
  flex-direction: column;
  padding: 1.75rem;
  border-radius: 1rem;
  border: 1px solid var(--surface-border);
  background: var(--surface);
  transition: transform 0.18s ease, box-shadow 0.18s ease, border-color 0.18s ease;
  color: inherit;
}
.project-card:hover {
  transform: translateY(-2px);
  box-shadow: 0 6px 20px color-mix(in srgb, var(--card-primary) 10%, transparent);
  border-color: color-mix(in srgb, var(--card-primary) 22%, var(--surface-border));
}
.project-card-head { display: flex; align-items: center; gap: 0.875rem; margin-bottom: 1rem; }
.project-card h3 {
  margin: 0;
  font-family: var(--font-display);
  font-size: 1.5rem;
  font-weight: 700;
  letter-spacing: -0.03em;
  color: var(--card-primary);
}
.project-lede { margin: 0; color: var(--text-muted); font-size: 0.95rem; flex: 1; }
.project-card-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
  margin-top: 1rem;
  padding-top: 1rem;
  border-top: 1px solid var(--surface-divider);
  font-size: 0.875rem;
  font-weight: 600;
  color: var(--card-primary);
}
.avatar {
  width: 3.5rem; height: 3.5rem; border-radius: 0.9rem; object-fit: cover;
  border: 1px solid var(--surface-border); background: #0e1016; flex-shrink: 0;
}
.avatar.lg { width: 5.5rem; height: 5.5rem; border-radius: 1.1rem; }
.section { margin: 2.25rem 0; }
.section-label {
  margin: 0 0 0.5rem;
  font-size: 0.75rem;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  color: var(--rig-primary);
  font-weight: 600;
}
.chip-list { display: flex; flex-wrap: wrap; gap: 8px; margin: 0; padding: 0; list-style: none; }
.chip {
  display: inline-flex; align-items: center;
  padding: 6px 10px; border-radius: 999px;
  border: 1px solid color-mix(in srgb, var(--rig-primary) 22%, var(--surface-border));
  background: color-mix(in srgb, var(--rig-primary) 6%, transparent);
  font-size: 13px; font-weight: 600; color: var(--rig-primary);
}
.ver-list { margin: 0; padding: 0; list-style: none; }
.ver-list li {
  display: flex; justify-content: space-between; gap: 12px;
  padding: 8px 0; border-bottom: 1px solid var(--surface-divider); font-size: 14px;
}
.ver-list a { color: var(--text); font-weight: 600; }
.ver-list a:hover { color: var(--rig-primary); }
.image-ref { margin-top: 1rem; font-family: "Geist Mono", ui-monospace, monospace; font-size: 12px; color: var(--rig-primary); word-break: break-all; }
.hero-row { display: flex; gap: 1.25rem; align-items: flex-start; }
.hero-meta { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; margin-bottom: 0.5rem; }
.two-col { display: grid; gap: 1.25rem; }
.site-footer {
  margin-top: 3rem;
  padding-top: 1.5rem;
  border-top: 1px solid var(--surface-divider);
  color: var(--text-muted);
  font-size: 0.875rem;
}
@media (min-width: 768px) { .two-col { grid-template-columns: 1fr 1fr; } }
@media (max-width: 700px) {
  .stats-row { grid-template-columns: 1fr; }
  .hero-row { flex-direction: column; }
}
`;

function page(title: string, body: string): string {
  return `<!DOCTYPE html>
<html lang="en" data-vk-theme="dark">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>${Bun.escapeHTML(title)}</title>
  <link rel="preconnect" href="https://fonts.googleapis.com" />
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
  <link href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:opsz,wght@12..96,400..800&family=Geist+Mono:wght@400..600&display=swap" rel="stylesheet" />
  <link rel="stylesheet" href="https://ui.slopkit.dev/slopkit-ui.css" />
  <script type="importmap">{"imports":{"@slopkit/":"https://ui.slopkit.dev/"}}</script>
  <style>${CSS}</style>
</head>
<body>
  <div class="page-shell">${body}</div>
  <script type="module">import '@slopkit/vk-all.js';</script>
</body>
</html>
`;
}

function siteHeader(tagline: string): string {
  return `<header class="site-header">
    <div class="brand">
      ${SK_MARK}
      <div class="brand-text">
        <h1 class="logo-text">SlopKit</h1>
        <p class="logo-tagline">${Bun.escapeHTML(tagline)}</p>
      </div>
    </div>
  </header>`;
}

export function renderArtifactCard(card: ArtifactCard): string {
  const layerChips = card.layers
    .map(
      (l) =>
        `<li><a class="chip" href="${Bun.escapeHTML(l.cardUrl)}">${Bun.escapeHTML(l.name)}</a></li>`,
    )
    .join("");
  const secretRows = card.secrets.length
    ? card.secrets
        .map(
          (s) =>
            `<li><span>${Bun.escapeHTML(s.name)}</span><span>${s.required ? "required" : "optional"}</span></li>`,
        )
        .join("")
    : "<li><span>None declared</span><span>—</span></li>";
  const versions = card.versions
    .map(
      (v) =>
        `<li><a href="${Bun.escapeHTML(websiteUrl({ repo: card.repo, kind: card.kind, name: card.name, tag: v.tag }))}">${Bun.escapeHTML(v.tag)}</a><span>${(v.sizeBytes / (1024 * 1024)).toFixed(1)} MiB</span></li>`,
    )
    .join("");

  const body = `
    ${siteHeader(`Rig · ${card.kind}`)}
    <main>
      <section class="hero">
        <div class="hero-row">
          <img class="avatar lg" src="${Bun.escapeHTML(card.avatarUrl)}" alt="" />
          <div>
            <div class="hero-meta">
              <vk-badge variant="soft">${Bun.escapeHTML(card.kind)}</vk-badge>
              <vk-badge variant="outline">${Bun.escapeHTML(card.tag)}</vk-badge>
            </div>
            <h2 class="hero-title">${Bun.escapeHTML(card.name)}</h2>
            <p class="hero-lede">${Bun.escapeHTML(card.description)}</p>
            <div class="image-ref">${Bun.escapeHTML(card.image)}</div>
          </div>
        </div>
      </section>
      <div class="stats-row">
        <vk-stat title="Pulls (est.)" value="${card.pulls.toLocaleString()}" variant="outlined"></vk-stat>
        <vk-stat title="Closure MiB" value="${String(card.sizeMiB)}" variant="outlined"></vk-stat>
        <vk-stat title="Versions" value="${String(card.versions.length)}" variant="outlined"></vk-stat>
      </div>
      <div class="two-col">
        <vk-card variant="elevated">
          <span slot="header">${card.kind === "agent" ? "Layer stack" : "Depends"}</span>
          <ul class="chip-list">${layerChips || "<li class='chip'>none</li>"}</ul>
        </vk-card>
        <vk-card variant="elevated">
          <span slot="header">Secretspec</span>
          <ul class="ver-list">${secretRows}</ul>
        </vk-card>
        <vk-card variant="elevated">
          <span slot="header">Published tags</span>
          <ul class="ver-list">${versions}</ul>
        </vk-card>
        <vk-card variant="elevated">
          <span slot="header">Pull</span>
          <pre>${Bun.escapeHTML(card.pullCommand)}</pre>
        </vk-card>
      </div>
    </main>
    <footer class="site-footer">SlopKit Rig · lime · compose, push, run</footer>`;
  return page(`${card.name} · SlopKit Rig`, body);
}

export function renderRepoHome(catalog: RepoCatalog): string {
  const agentTiles = catalog.agents
    .map(
      (a) => `
      <a class="project-card" href="agents/${Bun.escapeHTML(a.name)}@${Bun.escapeHTML(a.latest)}">
        <div class="project-card-head">
          <img class="avatar" src="${Bun.escapeHTML(a.avatarUrl)}" alt="" />
          <h3>${Bun.escapeHTML(a.name)}</h3>
        </div>
        <p class="project-lede">${Bun.escapeHTML(a.description)}</p>
        <div class="project-card-footer">
          <vk-badge variant="soft">${Bun.escapeHTML(a.latest)}</vk-badge>
          <span>${(a.sizeBytes / (1024 * 1024)).toFixed(1)} MiB</span>
        </div>
      </a>`,
    )
    .join("");
  const layerChips = catalog.layers
    .map(
      (l) =>
        `<li><a class="chip" href="layers/${Bun.escapeHTML(l.name)}@${Bun.escapeHTML(l.latest)}">${Bun.escapeHTML(l.name)}</a></li>`,
    )
    .join("");
  const totalPulls = [...catalog.agents, ...catalog.layers].reduce((n, e) => n + e.pulls, 0);
  const totalBytes = catalog.agents.reduce((n, e) => n + e.sizeBytes, 0);

  const body = `
    ${siteHeader("Rig")}
    <main>
      <section class="hero">
        <h2 class="hero-title">Agents in this cache</h2>
        <p class="hero-lede">${Bun.escapeHTML(catalog.repo)} — ${catalog.agents.length} agents, ${catalog.layers.length} layers. Updated ${Bun.escapeHTML(catalog.updatedAt.slice(0, 10))}. Anonymous pull; push signs with secretspec S3 credentials.</p>
      </section>
      <div class="stats-row">
        <vk-stat title="Pulls (est.)" value="${totalPulls.toLocaleString()}" variant="outlined"></vk-stat>
        <vk-stat title="Agents MiB" value="${(totalBytes / (1024 * 1024)).toFixed(0)}" variant="outlined"></vk-stat>
        <vk-stat title="Agents" value="${String(catalog.agents.length)}" variant="outlined"></vk-stat>
      </div>
      <section class="section">
        <p class="section-label">Agents</p>
        <div class="projects">${agentTiles || "<p class='hero-lede'>No agents published yet.</p>"}</div>
      </section>
      <section class="section">
        <p class="section-label">Layers</p>
        <ul class="chip-list">${layerChips || "<li class='chip'>none yet</li>"}</ul>
      </section>
      <section class="section">
        <p class="section-label">Pull an agent</p>
        <pre>rig pull ${Bun.escapeHTML(catalog.repo)}/agents/&lt;name&gt;@latest</pre>
      </section>
    </main>
    <footer class="site-footer">SlopKit Rig · lime · compose, push, run</footer>`;
  return page(`SlopKit Rig · ${catalog.repo}`, body);
}

import type { ArtifactCard, RepoCatalog } from "./card.ts";
import { websiteUrl } from "./image-ref.ts";

const CSS = `
:root {
  --bg: #0c0b09;
  --surface: #16140f;
  --surface-high: #1e1b14;
  --border: rgba(255,244,224,0.08);
  --accent: #e8a45a;
  --accent-subtle: rgba(232,164,90,0.35);
  --text-primary: #f4efe6;
  --text-muted: #9a9184;
  --radius: 20px;
  --gap: 16px;
}
* { box-sizing: border-box; }
html, body { margin: 0; padding: 0; background: var(--bg); color: var(--text-primary); }
body {
  font-family: "Karla", sans-serif;
  min-height: 100vh;
  padding: 32px 24px 64px;
}
.wrap { max-width: 1120px; margin: 0 auto; }
.kicker {
  font-family: "Fraunces", serif;
  font-size: 13px;
  letter-spacing: 0.14em;
  text-transform: uppercase;
  color: var(--accent);
  margin-bottom: 8px;
}
.page-title {
  font-family: "Fraunces", serif;
  font-weight: 560;
  font-size: clamp(32px, 5vw, 48px);
  margin: 0 0 8px;
}
.lede { color: var(--text-muted); margin: 0 0 28px; max-width: 52ch; }
.bento-grid {
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  gap: var(--gap);
  grid-template-areas:
    "hero  hero  pulls size"
    "hero  hero  vers  layers"
    "secret versions versions cmd";
}
.bento-grid.repo {
  grid-template-areas:
    "hero  hero  pulls size"
    "hero  hero  agents agents"
    "layers layers vers cmd";
}
.bento-cell {
  border-radius: var(--radius);
  padding: 28px;
  border: 1px solid var(--border);
  background: var(--surface);
  overflow: hidden;
  position: relative;
  animation: cellIn 0.55s cubic-bezier(0.16, 1, 0.3, 1) both;
  transition: transform 0.3s cubic-bezier(0.34, 1.56, 0.64, 1), box-shadow 0.3s ease, border-color 0.3s ease;
  will-change: transform;
}
.bento-cell:nth-child(1) { animation-delay: 0ms; }
.bento-cell:nth-child(2) { animation-delay: 60ms; }
.bento-cell:nth-child(3) { animation-delay: 120ms; }
.bento-cell:nth-child(4) { animation-delay: 180ms; }
.bento-cell:nth-child(5) { animation-delay: 240ms; }
.bento-cell:nth-child(6) { animation-delay: 300ms; }
.bento-cell:nth-child(7) { animation-delay: 360ms; }
.bento-cell:nth-child(8) { animation-delay: 420ms; }
.bento-grid:has(.bento-cell:hover) .bento-cell:not(:hover) { opacity: 0.65; transition: opacity 0.25s ease; }
.bento-cell:hover {
  transform: translateY(-5px) scale(1.015);
  box-shadow: 0 24px 60px rgba(0, 0, 0, 0.35);
  border-color: var(--accent-subtle);
}
.bento-cell:hover .cell-icon { transform: translateY(-3px); }
.cell-icon { width: 24px; height: 24px; color: var(--accent); stroke-width: 1.5; transition: transform 0.35s cubic-bezier(0.34, 1.56, 0.64, 1); }
.cell-hero { grid-area: hero; background: var(--surface-high); padding: 32px; }
.cell-pulls { grid-area: pulls; }
.cell-size { grid-area: size; }
.cell-vers { grid-area: vers; }
.cell-layers { grid-area: layers; }
.cell-secret { grid-area: secret; }
.cell-versions { grid-area: versions; }
.cell-cmd { grid-area: cmd; background: linear-gradient(160deg, #2a2116 0%, #16140f 70%); }
.cell-agents { grid-area: agents; }
.label { font-size: 12px; letter-spacing: 0.08em; text-transform: uppercase; color: var(--text-muted); margin: 10px 0 0; }
.stat { font-family: "Fraunces", serif; font-size: 56px; line-height: 0.95; margin: 12px 0 0; }
.hero-row { display: flex; gap: 22px; align-items: flex-start; }
.avatar {
  width: 96px; height: 96px; border-radius: 18px; object-fit: cover;
  border: 1px solid var(--border); flex-shrink: 0; background: #111;
}
.hero h1 { font-family: "Fraunces", serif; font-size: 34px; margin: 0 0 8px; }
.hero p { margin: 0; color: var(--text-muted); }
.image-ref {
  margin-top: 18px; font-family: "IBM Plex Mono", ui-monospace, monospace;
  font-size: 12px; color: var(--accent); word-break: break-all;
}
.chip-list { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 14px; padding: 0; list-style: none; }
.chip {
  display: inline-flex; align-items: center; gap: 6px;
  padding: 6px 10px; border-radius: 999px; border: 1px solid var(--border);
  background: #0c0b09; font-size: 13px; color: var(--text-primary); text-decoration: none;
}
.chip:hover { border-color: var(--accent-subtle); }
.ver-list { margin: 14px 0 0; padding: 0; list-style: none; }
.ver-list li {
  display: flex; justify-content: space-between; gap: 12px;
  padding: 8px 0; border-bottom: 1px solid var(--border); font-size: 14px;
}
.ver-list a { color: var(--text-primary); text-decoration: none; }
code, pre {
  font-family: "IBM Plex Mono", ui-monospace, monospace;
  font-size: 12px; color: var(--text-primary);
}
pre {
  margin: 14px 0 0; white-space: pre-wrap; word-break: break-all;
  background: #0c0b09; padding: 12px 14px; border-radius: 12px; border: 1px solid var(--border);
}
.agent-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(180px, 1fr)); gap: 12px; margin-top: 16px; }
.agent-tile {
  display: flex; gap: 12px; align-items: center; text-decoration: none; color: inherit;
  padding: 10px; border-radius: 14px; border: 1px solid var(--border); background: #0c0b09;
}
.agent-tile img { width: 44px; height: 44px; border-radius: 10px; object-fit: cover; }
.agent-tile strong { display: block; font-size: 14px; }
.agent-tile span { color: var(--text-muted); font-size: 12px; }
@keyframes cellIn {
  from { opacity: 0; transform: translateY(18px); }
  to { opacity: 1; transform: translateY(0); }
}
@media (max-width: 900px) {
  .bento-grid, .bento-grid.repo {
    grid-template-columns: repeat(2, 1fr);
    grid-template-areas: none;
  }
  .bento-cell { grid-column: span 1 !important; grid-row: span 1 !important; }
}
@media (max-width: 520px) {
  .bento-grid, .bento-grid.repo { grid-template-columns: 1fr; }
  .hero-row { flex-direction: column; }
}
`;

function page(title: string, body: string, extraClass = ""): string {
  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>${Bun.escapeHTML(title)}</title>
  <link rel="preconnect" href="https://fonts.googleapis.com" />
  <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
  <link href="https://fonts.googleapis.com/css2?family=Fraunces:opsz,wght@9..144,560;9..144,640&family=IBM+Plex+Mono:wght@400;500&family=Karla:wght@400;500&display=swap" rel="stylesheet" />
  <style>${CSS}</style>
</head>
<body>
  <div class="wrap">${body}</div>
  <script src="https://unpkg.com/lucide@latest/dist/umd/lucide.min.js"></script>
  <script>lucide.createIcons();</script>
</body>
</html>
`.replace("bento-grid\"", extraClass ? `bento-grid ${extraClass}"` : "bento-grid\"");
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
    <p class="kicker">kit ${card.kind}</p>
    <div class="bento-grid">
      <article class="bento-cell cell-hero hero">
        <div class="hero-row">
          <img class="avatar" src="${Bun.escapeHTML(card.avatarUrl)}" alt="" />
          <div>
            <h1>${Bun.escapeHTML(card.name)}</h1>
            <p>${Bun.escapeHTML(card.description)}</p>
            <div class="image-ref">${Bun.escapeHTML(card.image)}</div>
          </div>
        </div>
      </article>
      <article class="bento-cell cell-pulls">
        <i data-lucide="download" class="cell-icon"></i>
        <div class="stat">${card.pulls.toLocaleString()}</div>
        <p class="label">Pulls (est.)</p>
      </article>
      <article class="bento-cell cell-size">
        <i data-lucide="hard-drive" class="cell-icon"></i>
        <div class="stat">${card.sizeMiB}</div>
        <p class="label">Closure MiB</p>
      </article>
      <article class="bento-cell cell-vers">
        <i data-lucide="git-branch" class="cell-icon"></i>
        <div class="stat">${card.versions.length}</div>
        <p class="label">Versions</p>
      </article>
      <article class="bento-cell cell-layers">
        <i data-lucide="layers" class="cell-icon"></i>
        <p class="label">${card.kind === "agent" ? "Layer stack" : "Depends"}</p>
        <ul class="chip-list">${layerChips || "<li class='chip'>none</li>"}</ul>
      </article>
      <article class="bento-cell cell-secret">
        <i data-lucide="key-round" class="cell-icon"></i>
        <p class="label">Secretspec</p>
        <ul class="ver-list">${secretRows}</ul>
      </article>
      <article class="bento-cell cell-versions">
        <i data-lucide="history" class="cell-icon"></i>
        <p class="label">Published tags</p>
        <ul class="ver-list">${versions}</ul>
      </article>
      <article class="bento-cell cell-cmd">
        <i data-lucide="terminal" class="cell-icon"></i>
        <p class="label">Pull</p>
        <pre>${Bun.escapeHTML(card.pullCommand)}</pre>
      </article>
    </div>`;
  return page(`${card.name} · kit ${card.kind}`, body);
}

export function renderRepoHome(catalog: RepoCatalog): string {
  const agentTiles = catalog.agents
    .map(
      (a) => `
      <a class="agent-tile" href="agents/${Bun.escapeHTML(a.name)}@${Bun.escapeHTML(a.latest)}">
        <img src="${Bun.escapeHTML(a.avatarUrl)}" alt="" />
        <div>
          <strong>${Bun.escapeHTML(a.name)}</strong>
          <span>${Bun.escapeHTML(a.latest)} · ${(a.sizeBytes / (1024 * 1024)).toFixed(1)} MiB</span>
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
    <p class="kicker">kit repository</p>
    <h1 class="page-title">Agents in this cache</h1>
    <p class="lede">${Bun.escapeHTML(catalog.repo)} — ${catalog.agents.length} agents, ${catalog.layers.length} layers. Updated ${Bun.escapeHTML(catalog.updatedAt.slice(0, 10))}.</p>
    <div class="bento-grid repo">
      <article class="bento-cell cell-hero hero">
        <div class="hero-row">
          <img class="avatar" src="avatar.png" alt="" />
          <div>
            <h1>Image catalog</h1>
            <p>Every published agent NAR and its layer cards. Anonymous pull; push signs with secretspec S3 credentials.</p>
            <div class="image-ref">${Bun.escapeHTML(catalog.repo)}</div>
          </div>
        </div>
      </article>
      <article class="bento-cell cell-pulls">
        <i data-lucide="download" class="cell-icon"></i>
        <div class="stat">${totalPulls.toLocaleString()}</div>
        <p class="label">Pulls (est.)</p>
      </article>
      <article class="bento-cell cell-size">
        <i data-lucide="hard-drive" class="cell-icon"></i>
        <div class="stat">${(totalBytes / (1024 * 1024)).toFixed(0)}</div>
        <p class="label">Agents MiB</p>
      </article>
      <article class="bento-cell cell-agents">
        <i data-lucide="users" class="cell-icon"></i>
        <p class="label">Agents</p>
        <div class="agent-grid">${agentTiles || "<p class='lede'>No agents published yet.</p>"}</div>
      </article>
      <article class="bento-cell cell-layers">
        <i data-lucide="layers" class="cell-icon"></i>
        <p class="label">Layers</p>
        <ul class="chip-list">${layerChips || "<li class='chip'>none yet</li>"}</ul>
      </article>
      <article class="bento-cell cell-vers">
        <i data-lucide="package" class="cell-icon"></i>
        <div class="stat">${catalog.agents.length}</div>
        <p class="label">Agents</p>
      </article>
      <article class="bento-cell cell-cmd">
        <i data-lucide="terminal" class="cell-icon"></i>
        <p class="label">Pull an agent</p>
        <pre>kit pull ${Bun.escapeHTML(catalog.repo)}/agents/&lt;name&gt;@latest</pre>
      </article>
    </div>`;
  return page(`kit repo · ${catalog.repo}`, body);
}

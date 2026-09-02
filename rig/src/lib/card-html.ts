import type {
  ArtifactCard,
  CardLayerRef,
  CardRunCommand,
  CardSecret,
  CardSkill,
  RepoCatalog,
  RepoCatalogEntry,
} from "./card.ts";
import { websiteUrl } from "./image-ref.ts";
import { runCommandsFor } from "./card-build.ts";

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
a.brand { color: inherit; }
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
  grid-template-columns: repeat(2, 1fr);
  gap: 1rem;
  margin: 1.5rem 0 2rem;
}
@media (min-width: 768px) {
  .stats-row { grid-template-columns: repeat(4, 1fr); }
}
.catalog-list { display: flex; flex-direction: column; gap: 0.75rem; }
.catalog-row {
  display: grid;
  grid-template-columns: auto 1fr;
  gap: 0.9rem 1.1rem;
  padding: 1.1rem 1.2rem;
  border-radius: 1rem;
  border: 1px solid var(--surface-border);
  background: var(--surface);
  color: inherit;
  transition: transform 0.18s ease, box-shadow 0.18s ease, border-color 0.18s ease;
}
.catalog-row:hover {
  transform: translateY(-1px);
  box-shadow: 0 6px 20px color-mix(in srgb, var(--rig-primary) 10%, transparent);
  border-color: color-mix(in srgb, var(--rig-primary) 22%, var(--surface-border));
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
.catalog-lede { margin: 0; color: var(--text-muted); font-size: 0.95rem; }
.catalog-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 0.35rem 0.85rem;
  margin: 0.55rem 0 0;
  font-size: 0.8rem;
  color: var(--text-muted);
  font-variant-numeric: tabular-nums;
}
.catalog-row-body .chip-list { margin-top: 0.65rem; }
.catalog-aside {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.4rem 0.6rem;
  grid-column: 2;
}
@media (min-width: 768px) {
  .catalog-row { grid-template-columns: auto 1fr auto; align-items: center; }
  .catalog-aside { grid-column: auto; flex-direction: column; align-items: flex-end; }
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
.table-wrap { overflow-x: auto; }
.crumbs { margin: 0 0 1.5rem; }
.crumbs ol {
  display: flex; flex-wrap: wrap; gap: 0.35rem 0.5rem;
  margin: 0; padding: 0; list-style: none;
  font-size: 0.875rem; color: var(--text-muted);
}
.crumbs li { display: flex; align-items: center; gap: 0.5rem; }
.crumbs li:not(:last-child)::after { content: "/"; color: var(--surface-border); }
.crumbs a { color: var(--rig-primary); font-weight: 600; }
.crumbs a:hover { text-decoration: underline; }
.crumbs [aria-current="page"] { color: var(--text); font-weight: 600; }
.install { margin: 0 0 2.25rem; }
.install-card {
  padding: 1.5rem 1.75rem;
  border-radius: 1.15rem;
  border: 1px solid color-mix(in srgb, var(--rig-primary) 35%, var(--surface-border));
  background: color-mix(in srgb, var(--rig-primary) 7%, var(--surface));
  box-shadow: 0 12px 40px color-mix(in srgb, var(--rig-primary) 12%, transparent);
}
.install-label {
  margin: 1.1rem 0 0.4rem;
  font-size: 0.7rem;
  letter-spacing: 0.14em;
  text-transform: uppercase;
  font-weight: 700;
  color: var(--rig-primary);
}
.install-label:first-child { margin-top: 0; }
.install pre {
  font-size: 0.95rem;
  border-color: color-mix(in srgb, var(--rig-primary) 25%, var(--surface-border));
}
.ver-table { width: 100%; border-collapse: collapse; font-size: 0.9rem; }
.ver-table th {
  text-align: left;
  font-size: 0.7rem;
  letter-spacing: 0.1em;
  text-transform: uppercase;
  color: var(--text-muted);
  padding: 0.5rem 0.75rem 0.5rem 0;
  border-bottom: 1px solid var(--surface-divider);
}
.ver-table td {
  padding: 0.75rem 0.75rem 0.75rem 0;
  border-bottom: 1px solid var(--surface-divider);
  vertical-align: middle;
}
.ver-table a { color: var(--rig-primary); font-weight: 700; }
.ver-table a:hover { text-decoration: underline; }
.ver-table .muted { color: var(--text-muted); font-variant-numeric: tabular-nums; }
.ver-table code { color: var(--text); font-size: 0.85em; }
.layer-list { display: grid; gap: 1.25rem; }
.layer-panel {
  padding: 1.35rem 1.5rem;
  border-radius: 1rem;
  border: 1px solid var(--surface-border);
  background: var(--surface);
}
.layer-head {
  display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem 0.75rem;
  margin-bottom: 0.45rem;
}
.layer-panel h3 {
  margin: 0;
  font-family: var(--font-display);
  font-size: 1.25rem;
  font-weight: 700;
  letter-spacing: -0.03em;
}
.layer-panel h3 a { color: var(--rig-primary); }
.layer-panel h3 a:hover { text-decoration: underline; }
.layer-desc { margin: 0 0 0.85rem; color: var(--text-muted); }
.layer-group { margin: 0.9rem 0 0; }
.layer-group h4 {
  margin: 0 0 0.4rem;
  font-size: 0.7rem;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  color: var(--rig-primary);
}
.cmd-list { margin: 0; padding: 0; list-style: none; }
.cmd-list li {
  font-family: "Geist Mono", ui-monospace, monospace;
  font-size: 0.8rem;
  padding: 0.4rem 0;
  border-bottom: 1px solid var(--surface-divider);
  word-break: break-word;
}
.cmd-list .k { color: var(--rig-primary); font-weight: 600; margin-right: 0.55rem; }
.identity { font-size: 0.85rem; color: var(--text-muted); }
.identity dt { font-size: 0.7rem; letter-spacing: 0.12em; text-transform: uppercase; color: var(--rig-primary); margin: 0.85rem 0 0.25rem; font-weight: 600; }
.identity dt:first-child { margin-top: 0; }
.identity dd { margin: 0; }
.identity code { color: var(--text); word-break: break-all; font-size: 0.8rem; }
.hash-short { font-family: "Geist Mono", ui-monospace, monospace; font-size: 0.75rem; color: var(--text-muted); }
.desc-empty { color: var(--text-muted); font-style: italic; }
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

const REPO_HOME = "../../index.html";

function esc(value: string): string {
  return Bun.escapeHTML(value);
}

function siteHeader(tagline: string, homeHref?: string): string {
  const inner = `${SK_MARK}
      <div class="brand-text">
        <h1 class="logo-text">SlopKit</h1>
        <p class="logo-tagline">${esc(tagline)}</p>
      </div>`;
  const brand = homeHref
    ? `<a class="brand" href="${esc(homeHref)}">${inner}</a>`
    : `<div class="brand">${inner}</div>`;
  return `<header class="site-header">${brand}</header>`;
}

function formatDay(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toISOString().slice(0, 10);
}

function formatBytes(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function shortHash(hash: string | undefined): string {
  if (!hash) return "";
  return hash.length > 18 ? `${hash.slice(0, 18)}…` : hash;
}

function chips(items: string[], hrefOf?: (item: string) => string | undefined): string {
  if (!items.length) return "";
  return `<ul class="chip-list">${items
    .map((item) => {
      const href = hrefOf?.(item);
      return href
        ? `<li><a class="chip" href="${esc(href)}">${esc(item)}</a></li>`
        : `<li><span class="chip">${esc(item)}</span></li>`;
    })
    .join("")}</ul>`;
}

function group(title: string, inner: string): string {
  if (!inner) return "";
  return `<div class="layer-group"><h4>${esc(title)}</h4>${inner}</div>`;
}

function skillChip(skill: CardSkill): string {
  const label = skill.rev ? `${skill.name}@${skill.rev.slice(0, 7)}` : skill.name;
  if (skill.url) {
    return `<li><a class="chip" href="${esc(skill.url)}">${esc(label)}</a></li>`;
  }
  return `<li><span class="chip">${esc(label)}</span></li>`;
}

function renderSkills(skills: CardSkill[] | undefined): string {
  if (!skills?.length) return "";
  return `<ul class="chip-list">${skills.map(skillChip).join("")}</ul>`;
}

function cmdRows(
  rows: { key: string; value: string }[],
): string {
  if (!rows.length) return "";
  return `<ul class="cmd-list">${rows
    .map(
      (row) =>
        `<li><span class="k">${esc(row.key)}</span><span>${esc(row.value)}</span></li>`,
    )
    .join("")}</ul>`;
}

function secretsTable(secrets: CardSecret[] | undefined): string {
  if (!secrets?.length) return "";
  const rows = secrets
    .map((secret) => {
      const badge = secret.required
        ? `<vk-badge variant="soft">required</vk-badge>`
        : `<vk-badge variant="outline">optional</vk-badge>`;
      const description = secret.description
        ? esc(secret.description)
        : `<span class="muted">—</span>`;
      return `<tr>
        <td><code>${esc(secret.name)}</code></td>
        <td>${badge}</td>
        <td>${description}</td>
      </tr>`;
    })
    .join("");
  return `<div class="table-wrap">
    <table class="ver-table">
      <thead>
        <tr><th>Name</th><th>Required</th><th>Description</th></tr>
      </thead>
      <tbody>${rows}</tbody>
    </table>
  </div>`;
}

function renderLayerPanel(layer: CardLayerRef, kindDir: string): string {
  const hooks = (layer.hooks ?? []).map((h) => ({ key: h.id, value: h.command }));
  const mcp = (layer.mcp ?? []).map((m) => ({
    key: m.name,
    value: m.description || m.command,
  }));
  const modelChips = [
    ...(layer.models?.default ? [`default ${layer.models.default}`] : []),
    ...(layer.models?.providers.flatMap((p) =>
      p.models.length ? p.models.map((n) => `${p.name}: ${n}`) : [p.name],
    ) ?? []),
  ];
  return `<article class="layer-panel" id="${esc(kindDir)}-${esc(layer.name)}">
    <div class="layer-head">
      <h3><a href="${esc(layer.cardUrl)}">${esc(layer.name)}</a></h3>
      <vk-badge variant="outline">@${esc(layer.tag)}</vk-badge>
      ${layer.narHash ? `<span class="hash-short">${esc(shortHash(layer.narHash))}</span>` : ""}
    </div>
    <p class="layer-desc">${layer.description ? esc(layer.description) : "No description."}</p>
    ${group("Skills", renderSkills(layer.skills))}
    ${group("Secrets", secretsTable(layer.secrets))}
    ${group("Hooks", cmdRows(hooks))}
    ${group("Packages", chips(layer.packages ?? []))}
    ${group("MCP", cmdRows(mcp))}
    ${group("Scripts", chips(layer.scripts ?? []))}
    ${group("Files", chips(layer.files ?? []))}
    ${group("Models", chips(modelChips))}
    ${group("Sandbox", chips([
      ...(layer.sandbox?.networkAllow.map((d) => `net ${d}`) ?? []),
      ...(layer.sandbox?.writeAllow.map((p) => `write ${p}`) ?? []),
    ]))}
    ${group("Depends", chips(layer.depends ?? []))}
  </article>`;
}

function breadcrumbs(card: ArtifactCard): string {
  const kindDir = card.kind === "agent" ? "agents" : "layers";
  const current = `${card.name}@${card.tag}`;
  return `<nav class="crumbs" aria-label="Breadcrumb">
    <ol>
      <li><a href="${REPO_HOME}">Repo</a></li>
      <li><a href="${REPO_HOME}#${kindDir}">${kindDir}</a></li>
      <li aria-current="page">${esc(current)}</li>
    </ol>
  </nav>`;
}

function installHero(card: ArtifactCard): string {
  const commands: CardRunCommand[] =
    card.runCommands && card.runCommands.length
      ? card.runCommands
      : runCommandsFor(card.kind, card.name, card.image);
  const blocks = commands
    .map(
      (c) =>
        `<p class="install-label">${esc(c.label)}</p><pre>${esc(c.command)}</pre>`,
    )
    .join("");
  return `<section class="install" id="install">
    <p class="section-label">Pull and run</p>
    <div class="install-card">${blocks}</div>
  </section>`;
}

function versionTable(card: ArtifactCard): string {
  if (!card.versions.length) {
    return `<p class="hero-lede">No published versions yet.</p>`;
  }
  const rows = card.versions
    .map((v) => {
      const href = websiteUrl({ repo: card.repo, kind: card.kind, name: card.name, tag: v.tag });
      const current = v.tag === card.tag ? ` <vk-badge variant="soft">this</vk-badge>` : "";
      return `<tr>
        <td><a href="${esc(href)}">${esc(v.tag)}</a>${current}</td>
        <td class="muted"><time datetime="${esc(v.publishedAt)}">${esc(formatDay(v.publishedAt))}</time></td>
        <td class="muted">${esc(formatBytes(v.sizeBytes))}</td>
        <td class="muted">${v.pulls.toLocaleString()}</td>
      </tr>`;
    })
    .join("");
  return `<div class="table-wrap">
    <table class="ver-table">
      <thead>
        <tr><th>Tag</th><th>Published</th><th>Size</th><th>Pulls</th></tr>
      </thead>
      <tbody>${rows}</tbody>
    </table>
  </div>`;
}

function selfLayer(card: ArtifactCard): CardLayerRef {
  return {
    name: card.name,
    tag: card.tag,
    image: card.image,
    cardUrl: card.image,
    narHash: card.narHash ?? "",
    description: card.description,
    depends: card.depends,
    packages: card.packages,
    scripts: card.scripts,
    skills:
      card.skillDetails ??
      card.skills.map((name) => ({ name })),
    models: card.modelsInfo,
    mcp: card.mcpServers,
    secrets: card.secrets,
    hooks: card.hooks,
    files: card.files,
    sandbox: card.sandboxRules,
  };
}

export function renderArtifactCard(card: ArtifactCard): string {
  const kindDir = card.kind === "agent" ? "agents" : "layers";
  const layerPanels = card.layers.map((l) => renderLayerPanel(l, kindDir)).join("");
  const harnesses = (card.harnesses ?? []).map((h) => `<vk-badge variant="outline">${esc(h)}</vk-badge>`).join("");
  const description = card.description?.trim()
    ? esc(card.description)
    : `<span class="desc-empty">No description published for this ${card.kind}.</span>`;
  const contentsPanel =
    card.kind === "layer" ? renderLayerPanel(selfLayer(card), "contents") : "";

  const body = `
    ${siteHeader(`Rig · ${card.kind}`, REPO_HOME)}
    <main>
      ${breadcrumbs(card)}
      <section class="hero">
        <div class="hero-row">
          <img class="avatar lg" src="${esc(card.avatarUrl)}" alt="" />
          <div>
            <div class="hero-meta">
              <vk-badge variant="soft">${esc(card.kind)}</vk-badge>
              <vk-badge variant="outline">${esc(card.tag)}</vk-badge>
              ${harnesses}
              ${card.defaultModel ? `<vk-badge variant="outline">${esc(card.defaultModel)}</vk-badge>` : ""}
            </div>
            <h2 class="hero-title">${esc(card.name)}</h2>
            <p class="hero-lede">${description}</p>
            <div class="image-ref">${esc(card.image)}</div>
          </div>
        </div>
      </section>
      ${installHero(card)}
      <div class="stats-row">
        <vk-stat title="Pulls (est.)" value="${card.pulls.toLocaleString()}" variant="outlined"></vk-stat>
        <vk-stat title="Closure MiB" value="${String(card.sizeMiB)}" variant="outlined"></vk-stat>
        <vk-stat title="Versions" value="${String(card.versions.length)}" variant="outlined"></vk-stat>
        <vk-stat title="Published" value="${esc(formatDay(card.publishedAt))}" variant="outlined"></vk-stat>
      </div>
      <section class="section" id="versions">
        <p class="section-label">Published versions</p>
        ${versionTable(card)}
      </section>
      <section class="section" id="${card.kind === "agent" ? "layers" : "contents"}">
        <p class="section-label">${card.kind === "agent" ? "Layers" : "This layer"}</p>
        <div class="layer-list">${card.kind === "agent" ? layerPanels || "<p class='hero-lede'>No layers in this stack.</p>" : contentsPanel}</div>
      </section>
      ${
        card.kind === "layer" && card.layers.length
          ? `<section class="section" id="depends">
        <p class="section-label">Depends</p>
        <div class="layer-list">${layerPanels}</div>
      </section>`
          : ""
      }
      <section class="section" id="identity">
        <p class="section-label">Identity</p>
        <vk-card variant="outlined">
          <dl class="identity">
            <dt>Image</dt><dd><code>${esc(card.image)}</code></dd>
            ${card.narHash ? `<dt>Digest</dt><dd><code>${esc(card.narHash)}</code></dd>` : ""}
            ${card.storePath ? `<dt>Store path</dt><dd><code>${esc(card.storePath)}</code></dd>` : ""}
            <dt>Published</dt><dd><time datetime="${esc(card.publishedAt)}">${esc(formatDay(card.publishedAt))}</time></dd>
          </dl>
        </vk-card>
      </section>
    </main>
    <footer class="site-footer">SlopKit Rig · lime · compose, push, run</footer>`;
  return page(`${card.name} · SlopKit Rig`, body);
}

function catalogRow(entry: RepoCatalogEntry): string {
  const kindDir = entry.kind === "agent" ? "agents" : "layers";
  const href = `${kindDir}/${esc(entry.name)}@${esc(entry.latest)}`;
  const published = entry.versions[0]?.publishedAt ? formatDay(entry.versions[0].publishedAt) : "";
  const related = entry.kind === "agent" ? (entry.stack ?? []) : (entry.depends ?? []);
  const packages = (entry.packages ?? []).slice(0, 6);
  const overflow = (entry.packages?.length ?? 0) - packages.length;
  const chipItems = [
    ...related,
    ...packages,
    ...(overflow > 0 ? [`+${overflow}`] : []),
  ];
  return `<a class="catalog-row" href="${href}">
    <img class="avatar" src="${esc(entry.avatarUrl)}" alt="" />
    <div class="catalog-row-body">
      <h3>${esc(entry.name)}</h3>
      <p class="catalog-lede">${entry.description ? esc(entry.description) : `<span class="desc-empty">No description.</span>`}</p>
      <div class="catalog-meta">
        ${published ? `<span>Published ${esc(published)}</span>` : ""}
        <span>${esc(formatBytes(entry.sizeBytes))}</span>
        <span>${entry.pulls.toLocaleString()} pulls</span>
        <span>${entry.versions.length} version${entry.versions.length === 1 ? "" : "s"}</span>
        ${(entry.skills ?? []).length ? `<span>${entry.skills!.length} skill${entry.skills!.length === 1 ? "" : "s"}</span>` : ""}
        ${(entry.mcp ?? []).length ? `<span>${entry.mcp!.length} MCP</span>` : ""}
      </div>
      ${chips(chipItems)}
    </div>
    <div class="catalog-aside">
      <vk-badge variant="soft">${esc(entry.kind)}</vk-badge>
      <vk-badge variant="outline">${esc(entry.latest)}</vk-badge>
    </div>
  </a>`;
}

export function renderRepoHome(catalog: RepoCatalog): string {
  const agentRows = catalog.agents.map((entry) => catalogRow(entry)).join("");
  const layerRows = catalog.layers.map((entry) => catalogRow(entry)).join("");
  const totalPulls = [...catalog.agents, ...catalog.layers].reduce((n, e) => n + e.pulls, 0);
  const totalBytes = [...catalog.agents, ...catalog.layers].reduce((n, e) => n + e.sizeBytes, 0);
  const empty = (kind: string) => `<p class="catalog-lede">No ${kind} published yet.</p>`;

  const body = `
    ${siteHeader("Rig")}
    <main>
      <div class="stats-row">
        <vk-stat title="Pulls (est.)" value="${totalPulls.toLocaleString()}" variant="outlined"></vk-stat>
        <vk-stat title="Size MiB" value="${(totalBytes / (1024 * 1024)).toFixed(0)}" variant="outlined"></vk-stat>
        <vk-stat title="Agents" value="${String(catalog.agents.length)}" variant="outlined"></vk-stat>
        <vk-stat title="Layers" value="${String(catalog.layers.length)}" variant="outlined"></vk-stat>
      </div>
      <section class="section" id="agents">
        <p class="section-label">Agents</p>
        <div class="catalog-list">${agentRows || empty("agents")}</div>
      </section>
      <section class="section" id="layers">
        <p class="section-label">Layers</p>
        <div class="catalog-list">${layerRows || empty("layers")}</div>
      </section>
      <section class="section">
        <p class="section-label">Pull</p>
        <pre>rig pull ${esc(catalog.repo)}/agents/&lt;name&gt;@latest
rig pull ${esc(catalog.repo)}/layers/&lt;name&gt;@latest</pre>
      </section>
    </main>
    <footer class="site-footer">SlopKit Rig · lime · compose, push, run</footer>`;
  return page(`SlopKit Rig · ${catalog.repo}`, body);
}

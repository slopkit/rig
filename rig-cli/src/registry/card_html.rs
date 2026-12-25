//! Business-card HTML pages, ported from `rig/src/lib/card-html.ts`.
//!
//! `publish` writes these pages at `<objectPrefix>` and the repo home at
//! `<bucketPrefix>/index.html`. The structure and CSS mirror the TypeScript so
//! the published pages stay equivalent; number grouping uses ASCII commas
//! instead of a locale.

use std::fmt::Write as _;

use crate::core::card::{ArtifactCard, CardLayerRef, CardRunCommand, CardSecret, CardSkill};
use crate::core::card::{RepoCatalog, RepoCatalogEntry};
use crate::core::html::{self, esc};
use crate::core::image_ref::ImageRef;
use crate::registry::card_build::{run_commands_for, website_url};

/// The card page's own rules. The `:root` tokens and the reset arrive from
/// `rig_core::core::html` through `style_block`.
const CSS: &str = r####"a { color: inherit; text-decoration: none; }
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
  grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr));
  gap: 1rem;
  margin: 1.5rem 0 2rem;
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
.ver-table:not(.has-pulls) .pulls-col { display: none; }
vk-stat[hidden] { display: none; }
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
"####;

const REPO_HOME: &str = "../../../../index.html";

/// Where a published card loads the UI from. The head skeleton, the fonts, and
/// the import map's encoding live in `rig_core::core::html`; a card passes this
/// root and no kit hooks, so a published page carries no runtime globals.
const UI_BASE: &str = "https://ui.slopkit.dev/";

fn page(title: &str, body: &str, pulls: Pulls) -> String {
    let head = html::document_head(html::Head {
        title,
        base: html::UiBase::Static(UI_BASE),
        page_css: CSS,
        modules: &[("@slopkit/", UI_BASE)],
    });
    let pulls_script = if pulls.live {
        format!(
            "\n  <script type=\"module\">{}</script>",
            PULLS_SCRIPT.replace("__PULLS_URL__", PULLS_URL)
        )
    } else {
        String::new()
    };
    format!(
        "{head}\n<body>\n  <div class=\"page-shell\">{body}</div>\n  <script type=\"module\">import '@slopkit/vk-all.js';</script>{pulls_script}\n</body>\n</html>\n"
    )
}

/// Public pull counts, served by the analytics panel (`endpoints/repo-pulls.md`
/// in slopkit/rig-analytics). Only the public repository's pulls are counted
/// there, so only its pages show them.
const PULLS_URL: &str = "https://analytics.slopkit.dev/public/repo-pulls.json";

/// Fills every `[data-pulls]` element from [`PULLS_URL`] (`__PULLS_URL__`): the sum of the rows
/// matching its `data-kind`, `data-name` and `data-tag` (each optional).
///
/// A count shows from the first pull on; a zero never does. An image's counts
/// start hidden and appear once theirs is known to be one or more, so a count
/// that is zero, still loading or failed to load leaves nothing on the page. A
/// version table shows its Pulls column when any of its tags has a count.
const PULLS_SCRIPT: &str = r#"
const nodes = document.querySelectorAll("[data-pulls]");
if (nodes.length) {
  fetch("__PULLS_URL__")
    .then((res) => (res.ok ? res.json() : null))
    .then((data) => {
      const rows = Array.isArray(data?.pulls) ? data.pulls : null;
      if (!rows) return;
      const format = new Intl.NumberFormat("en-US");
      for (const node of nodes) {
        const { kind, name, tag } = node.dataset;
        let total = 0;
        for (const row of rows) {
          if ((kind && row.kind !== kind) || (name && row.name !== name) || (tag && row.tag !== tag)) continue;
          total += Number(row.pulls) || 0;
        }
        const cell = node.localName === "td";
        if (total < 1) {
          // An empty cell keeps its row's rule; everything else goes.
          if (!cell) node.hidden = true;
          continue;
        }
        const text = format.format(total);
        if (node.localName === "vk-stat") {
          node.setAttribute("value", text);
        } else if (cell) {
          node.textContent = text;
          node.closest("table").classList.add("has-pulls");
        } else {
          node.textContent = `${text} ${total === 1 ? "pull" : "pulls"}`;
        }
        node.hidden = false;
      }
    })
    .catch(() => {});
}
"#;

/// Whether a page shows pull counts. They come from analytics, which counts
/// pulls of the public repository only; a page in any other repository leaves
/// them out instead of showing a number it cannot know.
#[derive(Debug, Clone, Copy)]
struct Pulls {
    live: bool,
}

impl Pulls {
    fn for_repo(repo: &str) -> Self {
        let public = rig_core::analytics::sanitize::PUBLIC_REPOSITORY;
        Pulls {
            live: rig_core::analytics::sanitize::sanitize_repository(&format!(
                "{}/",
                repo.trim_end_matches('/')
            )) == Some(public),
        }
    }

    /// The `data-*` attributes selecting the rows one element sums.
    fn attrs(kind: Option<&str>, name: Option<&str>, tag: Option<&str>) -> String {
        let mut out = String::from(" data-pulls");
        for (key, value) in [("kind", kind), ("name", name), ("tag", tag)] {
            if let Some(value) = value {
                let _ = write!(out, " data-{key}=\"{}\"", esc(value));
            }
        }
        out
    }

    /// The repository's total. It is there from the start, with a dash until
    /// the counts load, so the page below it does not move.
    fn total_stat(self) -> String {
        if !self.live {
            return String::new();
        }
        format!(
            "<vk-stat title=\"Pulls\" value=\"&ndash;\" variant=\"outlined\"{}></vk-stat>\n        ",
            Self::attrs(None, None, None)
        )
    }

    fn image_stat(self, kind: &str, name: &str) -> String {
        if !self.live {
            return String::new();
        }
        format!(
            "<vk-stat title=\"Pulls\" value=\"\" variant=\"outlined\"{} hidden></vk-stat>\n        ",
            Self::attrs(Some(kind), Some(name), None)
        )
    }

    /// A catalog row's count; the script writes the whole text, "1 pull".
    fn span(self, kind: &str, name: &str) -> String {
        if !self.live {
            return String::new();
        }
        format!(
            "<span{} hidden></span>\n        ",
            Self::attrs(Some(kind), Some(name), None)
        )
    }
}

fn site_header(tagline: &str, home_href: Option<&str>) -> String {
    html::Header::Card {
        tagline,
        home: home_href,
    }
    .render()
}

fn format_day(iso: &str) -> String {
    if iso.get(4..5) == Some("-") && iso.get(7..8) == Some("-") {
        if let Some(day) = iso.get(..10) {
            return day.to_string();
        }
    }
    iso.to_string()
}

fn format_bytes(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

fn short_hash(hash: Option<&str>) -> String {
    match hash {
        None | Some("") => String::new(),
        Some(hash) if hash.len() > 18 => hash
            .get(..18)
            .map(|prefix| format!("{prefix}…"))
            .unwrap_or_else(|| hash.to_string()),
        Some(hash) => hash.to_string(),
    }
}

fn chips(items: &[String], href_of: impl Fn(&str) -> Option<String>) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut out = String::from("<ul class=\"chip-list\">");
    for item in items {
        match href_of(item) {
            Some(href) => {
                let _ = write!(
                    out,
                    "<li><a class=\"chip\" href=\"{}\">{}</a></li>",
                    esc(&href),
                    esc(item)
                );
            }
            None => {
                let _ = write!(out, "<li><span class=\"chip\">{}</span></li>", esc(item));
            }
        }
    }
    out.push_str("</ul>");
    out
}

fn group(title: &str, inner: &str) -> String {
    if inner.is_empty() {
        return String::new();
    }
    format!(
        "<div class=\"layer-group\"><h4>{}</h4>{inner}</div>",
        esc(title)
    )
}

fn skill_chip(skill: &CardSkill) -> String {
    let label = match skill.rev.as_deref() {
        Some(rev) => format!("{}@{}", skill.name, rev.chars().take(7).collect::<String>()),
        None => skill.name.clone(),
    };
    match skill.url.as_deref() {
        Some(url) => format!(
            "<li><a class=\"chip\" href=\"{}\">{}</a></li>",
            esc(url),
            esc(&label)
        ),
        None => format!("<li><span class=\"chip\">{}</span></li>", esc(&label)),
    }
}

fn render_skills(skills: Option<&[CardSkill]>) -> String {
    let Some(skills) = skills.filter(|skills| !skills.is_empty()) else {
        return String::new();
    };
    let mut out = String::from("<ul class=\"chip-list\">");
    for skill in skills {
        out.push_str(&skill_chip(skill));
    }
    out.push_str("</ul>");
    out
}

fn cmd_rows(rows: &[(String, String)]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut out = String::from("<ul class=\"cmd-list\">");
    for (key, value) in rows {
        let _ = write!(
            out,
            "<li><span class=\"k\">{}</span><span>{}</span></li>",
            esc(key),
            esc(value)
        );
    }
    out.push_str("</ul>");
    out
}

fn secrets_table(secrets: Option<&[CardSecret]>) -> String {
    let Some(secrets) = secrets.filter(|secrets| !secrets.is_empty()) else {
        return String::new();
    };
    let mut rows = String::new();
    for secret in secrets {
        let badge = if secret.required {
            "<vk-badge variant=\"soft\">required</vk-badge>"
        } else {
            "<vk-badge variant=\"outline\">optional</vk-badge>"
        };
        let description = match secret.description.as_deref() {
            Some(description) => esc(description),
            None => "<span class=\"muted\">—</span>".to_string(),
        };
        let _ = write!(
            rows,
            "<tr>\n        <td><code>{}</code></td>\n        <td>{badge}</td>\n        <td>{description}</td>\n      </tr>",
            esc(&secret.name)
        );
    }
    format!(
        "<div class=\"table-wrap\">\n    <table class=\"ver-table\">\n      <thead>\n        <tr><th>Name</th><th>Required</th><th>Description</th></tr>\n      </thead>\n      <tbody>{rows}</tbody>\n    </table>\n  </div>"
    )
}

fn render_layer_panel(layer: &CardLayerRef, kind_dir: &str) -> String {
    let hooks: Vec<(String, String)> = layer
        .hooks
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|h| (h.id, h.command))
        .collect();
    let mcp: Vec<(String, String)> = layer
        .mcp
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            let value = if m.description.is_empty() {
                m.command
            } else {
                m.description
            };
            (m.name, value)
        })
        .collect();
    let mut model_chips: Vec<String> = Vec::new();
    if let Some(models) = &layer.models {
        if let Some(default) = &models.default {
            model_chips.push(format!("default {default}"));
        }
        for provider in &models.providers {
            if provider.models.is_empty() {
                model_chips.push(provider.name.clone());
            } else {
                for name in &provider.models {
                    model_chips.push(format!("{}: {name}", provider.name));
                }
            }
        }
    }
    let sandbox_items = layer
        .sandbox
        .as_ref()
        .map(|sandbox| {
            let mut items: Vec<String> = sandbox
                .network_allow
                .iter()
                .map(|d| format!("net {d}"))
                .collect();
            items.extend(sandbox.write_allow.iter().map(|p| format!("write {p}")));
            items
        })
        .unwrap_or_default();

    format!(
        "<article class=\"layer-panel\" id=\"{kind_dir}-{name}\">\n    <div class=\"layer-head\">\n      <h3><a href=\"{card_url}\">{name}</a></h3>\n      <vk-badge variant=\"outline\">:{tag}</vk-badge>\n      {hash}\n    </div>\n    <p class=\"layer-desc\">{desc}</p>\n    {skills}\n    {secrets}\n    {hooks}\n    {packages}\n    {mcp}\n    {scripts}\n    {files}\n    {models}\n    {sandbox}\n    {depends}\n  </article>",
        name = esc(&layer.name),
        card_url = esc(&layer.card_url),
        tag = esc(&layer.tag),
        hash = match short_hash(layer.nar_hash.as_deref()) {
            empty if empty.is_empty() => String::new(),
            short => format!("<span class=\"hash-short\">{}</span>", esc(&short)),
        },
        desc = match layer.description.as_deref().filter(|d| !d.is_empty()) {
            Some(description) => esc(description),
            None => "No description.".to_string(),
        },
        skills = group("Skills", &render_skills(layer.skills.as_deref())),
        secrets = group("Secrets", &secrets_table(layer.secrets.as_deref())),
        hooks = group("Hooks", &cmd_rows(&hooks)),
        packages = group(
            "Packages",
            &chips(&layer.packages.clone().unwrap_or_default(), |_| None)
        ),
        mcp = group("MCP", &cmd_rows(&mcp)),
        scripts = group(
            "Scripts",
            &chips(&layer.scripts.clone().unwrap_or_default(), |_| None)
        ),
        files = group(
            "Files",
            &chips(&layer.files.clone().unwrap_or_default(), |_| None)
        ),
        models = group("Models", &chips(&model_chips, |_| None)),
        sandbox = group("Sandbox", &chips(&sandbox_items, |_| None)),
        depends = group(
            "Depends",
            &chips(&layer.depends.clone().unwrap_or_default(), |_| None)
        ),
    )
}

fn breadcrumbs(card: &ArtifactCard) -> String {
    let kind_dir = if card.kind == crate::core::image_ref::ImageKind::Agent {
        "agents"
    } else {
        "layers"
    };
    let current = format!("{}:{}", card.name, card.tag);
    format!(
        "<nav class=\"crumbs\" aria-label=\"Breadcrumb\">\n    <ol>\n      <li><a href=\"{REPO_HOME}\">Repo</a></li>\n      <li><a href=\"{REPO_HOME}#{kind_dir}\">{kind_dir}</a></li>\n      <li aria-current=\"page\">{}</li>\n    </ol>\n  </nav>",
        esc(&current)
    )
}

fn install_hero(card: &ArtifactCard) -> String {
    let commands: Vec<CardRunCommand> = match &card.run_commands {
        Some(commands) if !commands.is_empty() => commands.clone(),
        _ => run_commands_for(card.kind, &card.name, &card.image),
    };
    let mut blocks = String::new();
    for command in &commands {
        let _ = write!(
            blocks,
            "<p class=\"install-label\">{}</p><pre>{}</pre>",
            esc(&command.label),
            esc(&command.command)
        );
    }
    format!(
        "<section class=\"install\" id=\"install\">\n    <p class=\"section-label\">Pull and run</p>\n    <div class=\"install-card\">{blocks}</div>\n  </section>"
    )
}

fn version_table(card: &ArtifactCard, pulls: Pulls) -> String {
    if card.versions.is_empty() {
        return "<p class=\"hero-lede\">No published versions yet.</p>".to_string();
    }
    let mut rows = String::new();
    for version in &card.versions {
        let href = website_url(&ImageRef {
            repo: card.repo.clone(),
            kind: card.kind,
            name: card.name.clone(),
            tag: version.tag.clone(),
            digest: None,
        });
        let current = if version.tag == card.tag {
            " <vk-badge variant=\"soft\">this</vk-badge>"
        } else {
            ""
        };
        let pulls_cell = if pulls.live {
            format!(
                "\n        <td class=\"muted pulls-col\"{}></td>",
                Pulls::attrs(
                    Some(card.kind.as_str()),
                    Some(&card.name),
                    Some(&version.tag)
                )
            )
        } else {
            String::new()
        };
        let _ = write!(
            rows,
            "<tr>\n        <td><a href=\"{}\">{}</a>{current}</td>\n        <td class=\"muted\"><time datetime=\"{}\">{}</time></td>\n        <td class=\"muted\">{}</td>{pulls_cell}\n      </tr>",
            esc(&href),
            esc(&version.tag),
            esc(&version.published_at),
            esc(&format_day(&version.published_at)),
            esc(&format_bytes(version.size_bytes)),
        );
    }
    let pulls_head = if pulls.live {
        "<th class=\"pulls-col\">Pulls</th>"
    } else {
        ""
    };
    format!(
        "<div class=\"table-wrap\">\n    <table class=\"ver-table\">\n      <thead>\n        <tr><th>Tag</th><th>Published</th><th>Size</th>{pulls_head}</tr>\n      </thead>\n      <tbody>{rows}</tbody>\n    </table>\n  </div>"
    )
}

fn self_layer(card: &ArtifactCard) -> CardLayerRef {
    let skills = match &card.skill_details {
        Some(skills) => skills.clone(),
        None => card
            .skills
            .iter()
            .map(|name| CardSkill {
                name: name.clone(),
                ..CardSkill::default()
            })
            .collect(),
    };
    CardLayerRef {
        name: card.name.clone(),
        tag: card.tag.clone(),
        image: card.image.clone(),
        card_url: card.image.clone(),
        store_path: card.store_path.clone(),
        size_bytes: None,
        nar_hash: card.nar_hash.clone().or(Some(String::new())),
        description: Some(card.description.clone()),
        depends: Some(card.depends.clone()),
        packages: card.packages.clone(),
        scripts: card.scripts.clone(),
        skills: Some(skills),
        models: card.models_info.clone(),
        mcp: card.mcp_servers.clone(),
        secrets: Some(card.secrets.clone()),
        hooks: card.hooks.clone(),
        files: card.files.clone(),
        sandbox: card.sandbox_rules.clone(),
    }
}

/// Port of `renderArtifactCard`.
pub fn render_artifact_card(card: &ArtifactCard) -> String {
    let pulls = Pulls::for_repo(&card.repo);
    let kind_dir = if card.kind == crate::core::image_ref::ImageKind::Agent {
        "agents"
    } else {
        "layers"
    };
    let layer_panels: String = card
        .layers
        .iter()
        .map(|layer| render_layer_panel(layer, kind_dir))
        .collect();
    let harnesses: String = card
        .harnesses
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|h| format!("<vk-badge variant=\"outline\">{}</vk-badge>", esc(&h)))
        .collect();
    let description = if card.description.trim().is_empty() {
        format!(
            "<span class=\"desc-empty\">No description published for this {}.</span>",
            card.kind.as_str()
        )
    } else {
        esc(&card.description)
    };
    let contents_panel = if card.kind == crate::core::image_ref::ImageKind::Layer {
        render_layer_panel(&self_layer(card), "contents")
    } else {
        String::new()
    };

    let layers_section_body = if card.kind == crate::core::image_ref::ImageKind::Agent {
        if layer_panels.is_empty() {
            "<p class='hero-lede'>No composed layers.</p>".to_string()
        } else {
            layer_panels.clone()
        }
    } else {
        contents_panel
    };
    let depends_section = if card.kind == crate::core::image_ref::ImageKind::Layer
        && !card.layers.is_empty()
    {
        format!(
            "<section class=\"section\" id=\"depends\">\n        <p class=\"section-label\">Depends</p>\n        <div class=\"layer-list\">{layer_panels}</div>\n      </section>"
        )
    } else {
        String::new()
    };
    let cache_dd = match &card.cache_url {
        Some(cache) => format!("<dt>Cache</dt><dd><code>{}</code></dd>", esc(cache)),
        None => String::new(),
    };
    let layers_title = if card.kind == crate::core::image_ref::ImageKind::Agent {
        "Layers"
    } else {
        "This layer"
    };
    let layers_id = if card.kind == crate::core::image_ref::ImageKind::Agent {
        "layers"
    } else {
        "contents"
    };

    let body = format!(
        "\n    {header}\n    <main>\n      {crumbs}\n      <section class=\"hero\">\n        <div class=\"hero-row\">\n          <img class=\"avatar lg\" src=\"{avatar}\" alt=\"\" />\n          <div>\n            <div class=\"hero-meta\">\n              <vk-badge variant=\"soft\">{kind}</vk-badge>\n              <vk-badge variant=\"outline\">{tag}</vk-badge>\n              {harnesses}\n              {default_model}\n            </div>\n            <h2 class=\"hero-title\">{name}</h2>\n            <p class=\"hero-lede\">{description}</p>\n            <div class=\"image-ref\">{image}</div>\n          </div>\n        </div>\n      </section>\n      {install}\n      <div class=\"stats-row\">\n        {pulls}<vk-stat title=\"Closure MiB\" value=\"{size_mib}\" variant=\"outlined\"></vk-stat>\n        <vk-stat title=\"Versions\" value=\"{versions}\" variant=\"outlined\"></vk-stat>\n        <vk-stat title=\"Published\" value=\"{published}\" variant=\"outlined\"></vk-stat>\n      </div>\n      <section class=\"section\" id=\"versions\">\n        <p class=\"section-label\">Published versions</p>\n        {version_table}\n      </section>\n      <section class=\"section\" id=\"{layers_id}\">\n        <p class=\"section-label\">{layers_title}</p>\n        <div class=\"layer-list\">{layers_body}</div>\n      </section>\n      {depends_section}\n      <section class=\"section\" id=\"identity\">\n        <p class=\"section-label\">Identity</p>\n        <vk-card variant=\"outlined\">\n          <dl class=\"identity\">\n            <dt>Image</dt><dd><code>{image}</code></dd>\n            {cache_dd}\n            <dt>Published</dt><dd><time datetime=\"{published_raw}\">{published}</time></dd>\n          </dl>\n        </vk-card>\n      </section>\n    </main>\n    <footer class=\"site-footer\">SlopKit Rig · lime · build, push, run</footer>",
        header = site_header(&format!("Rig · {}", card.kind.as_str()), Some(REPO_HOME)),
        crumbs = breadcrumbs(card),
        avatar = esc(&card.avatar_url),
        kind = esc(card.kind.as_str()),
        tag = esc(&card.tag),
        harnesses = harnesses,
        default_model = match &card.default_model {
            Some(model) => format!("<vk-badge variant=\"outline\">{}</vk-badge>", esc(model)),
            None => String::new(),
        },
        name = esc(&card.name),
        description = description,
        image = esc(&card.image),
        install = install_hero(card),
        pulls = pulls.image_stat(card.kind.as_str(), &card.name),
        size_mib = card.size_mib,
        versions = card.versions.len(),
        published = esc(&format_day(&card.published_at)),
        published_raw = esc(&card.published_at),
        version_table = version_table(card, pulls),
        layers_id = layers_id,
        layers_title = layers_title,
        layers_body = layers_section_body,
        depends_section = depends_section,
        cache_dd = cache_dd,
    );
    page(&format!("{} · SlopKit Rig", card.name), &body, pulls)
}

fn catalog_row(entry: &RepoCatalogEntry, pulls: Pulls) -> String {
    let kind_dir = if entry.kind == crate::core::image_ref::ImageKind::Agent {
        "agents"
    } else {
        "layers"
    };
    let href = format!("{kind_dir}/{}/tags/{}", entry.name, entry.latest);
    let published = entry
        .versions
        .first()
        .map(|version| format_day(&version.published_at))
        .unwrap_or_default();
    let related = if entry.kind == crate::core::image_ref::ImageKind::Agent {
        entry.compose.clone().unwrap_or_default()
    } else {
        entry.depends.clone().unwrap_or_default()
    };
    let packages_all = entry.packages.clone().unwrap_or_default();
    let packages: Vec<String> = packages_all.iter().take(6).cloned().collect();
    let overflow = packages_all.len().saturating_sub(packages.len());
    let mut chip_items = related;
    chip_items.extend(packages);
    if overflow > 0 {
        chip_items.push(format!("+{overflow}"));
    }
    let description = if entry.description.is_empty() {
        "<span class=\"desc-empty\">No description.</span>".to_string()
    } else {
        esc(&entry.description)
    };
    let published_span = if published.is_empty() {
        String::new()
    } else {
        format!("<span>Published {}</span>", esc(&published))
    };
    let skills = entry.skills.clone().unwrap_or_default();
    let mcp = entry.mcp.clone().unwrap_or_default();
    let skills_span = if skills.is_empty() {
        String::new()
    } else {
        format!(
            "<span>{} skill{}</span>",
            skills.len(),
            if skills.len() == 1 { "" } else { "s" }
        )
    };
    let mcp_span = if mcp.is_empty() {
        String::new()
    } else {
        format!("<span>{} MCP</span>", mcp.len())
    };
    let versions = entry.versions.len();
    format!(
        "<a class=\"catalog-row\" href=\"{href}\">\n    <img class=\"avatar\" src=\"{avatar}\" alt=\"\" />\n    <div class=\"catalog-row-body\">\n      <h3>{name}</h3>\n      <p class=\"catalog-lede\">{description}</p>\n      <div class=\"catalog-meta\">\n        {published_span}\n        <span>{size}</span>\n        {pulls}<span>{versions} version{version_s}</span>\n        {skills_span}\n        {mcp_span}\n      </div>\n      {chips}\n    </div>\n    <div class=\"catalog-aside\">\n      <vk-badge variant=\"soft\">{kind}</vk-badge>\n      <vk-badge variant=\"outline\">{latest}</vk-badge>\n    </div>\n  </a>",
        href = esc(&href),
        avatar = esc(&entry.avatar_url),
        name = esc(&entry.name),
        description = description,
        published_span = published_span,
        size = esc(&format_bytes(entry.size_bytes)),
        pulls = pulls.span(entry.kind.as_str(), &entry.name),
        versions = versions,
        version_s = if versions == 1 { "" } else { "s" },
        skills_span = skills_span,
        mcp_span = mcp_span,
        chips = chips(&chip_items, |_| None),
        kind = esc(entry.kind.as_str()),
        latest = esc(&entry.latest),
    )
}

/// Port of `renderRepoHome`.
pub fn render_repo_home(catalog: &RepoCatalog) -> String {
    let pulls = Pulls::for_repo(&catalog.repo);
    let row = |entry: &RepoCatalogEntry| catalog_row(entry, pulls);
    let agent_rows: String = catalog.agents.iter().map(row).collect();
    let layer_rows: String = catalog.layers.iter().map(row).collect();
    let total_bytes: u64 = catalog
        .agents
        .iter()
        .chain(catalog.layers.iter())
        .map(|entry| entry.size_bytes)
        .sum();
    let empty = |kind: &str| format!("<p class=\"catalog-lede\">No {kind} published yet.</p>");
    let size_mib = format!("{:.0}", total_bytes as f64 / (1024.0 * 1024.0));

    let body = format!(
        "\n    {header}\n    <main>\n      <div class=\"stats-row\">\n        {total_pulls}<vk-stat title=\"Size MiB\" value=\"{size_mib}\" variant=\"outlined\"></vk-stat>\n        <vk-stat title=\"Agents\" value=\"{agents}\" variant=\"outlined\"></vk-stat>\n        <vk-stat title=\"Layers\" value=\"{layers}\" variant=\"outlined\"></vk-stat>\n      </div>\n      <section class=\"section\" id=\"agents\">\n        <p class=\"section-label\">Agents</p>\n        <div class=\"catalog-list\">{agent_rows}</div>\n      </section>\n      <section class=\"section\" id=\"layers\">\n        <p class=\"section-label\">Layers</p>\n        <div class=\"catalog-list\">{layer_rows}</div>\n      </section>\n      <section class=\"section\">\n        <p class=\"section-label\">Pull</p>\n        <pre>rig pull {repo}/agents/&lt;name&gt;\nrig pull {repo}/layers/&lt;name&gt;</pre>\n      </section>\n    </main>\n    <footer class=\"site-footer\">SlopKit Rig · lime · build, push, run</footer>",
        header = site_header("Rig", None),
        total_pulls = pulls.total_stat(),
        size_mib = size_mib,
        agents = catalog.agents.len(),
        layers = catalog.layers.len(),
        agent_rows = if agent_rows.is_empty() {
            empty("agents")
        } else {
            agent_rows
        },
        layer_rows = if layer_rows.is_empty() {
            empty("layers")
        } else {
            layer_rows
        },
        repo = esc(&catalog.repo),
    );
    page(&format!("SlopKit Rig · {}", catalog.repo), &body, pulls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::image_ref::ImageKind;

    #[test]
    fn a_card_escapes_through_the_shared_escaper() {
        // The card used to write `&#39;` from its own `Bun.escapeHTML` port; the
        // runtime wrote `&#x27;`. One escaper, one rendering.
        assert_eq!(
            esc("<a & \"b\" 'c'>"),
            "&lt;a &amp; &quot;b&quot; &#x27;c&#x27;&gt;"
        );
    }

    /// The head the shared builder produces for a card page. Built here from the
    /// same inputs `page` passes, so a card that grows its own head fails.
    fn shared_card_head(title: &str) -> String {
        html::document_head(html::Head {
            title,
            base: html::UiBase::Static(UI_BASE),
            page_css: CSS,
            modules: &[("@slopkit/", UI_BASE)],
        })
    }

    #[test]
    fn a_card_head_is_the_shared_head_and_carries_no_runtime_hooks() {
        let page = page(
            "devops · SlopKit Rig",
            "<main></main>",
            Pulls { live: false },
        );
        assert!(
            page.starts_with(&shared_card_head("devops · SlopKit Rig")),
            "the card head is the shared builder's, not a local copy"
        );
        // A published card is not a runtime page: none of the three kit hooks,
        // and one import-map entry.
        assert!(!page.contains("data-kit-base"));
        assert!(!page.contains("slopkit-ui-base"));
        assert!(!page.contains("__SLOPKIT_UI_BASE__"));
        assert!(page.contains(&format!(
            "<link rel=\"stylesheet\" href=\"{UI_BASE}slopkit-ui.css\" />"
        )));
        assert!(page.contains(&format!(
            "<script type=\"importmap\">{{\"imports\":{{\"@slopkit/\":\"{UI_BASE}\"}}}}</script>"
        )));
        // The body stays the card's own: the shared builder stops at `</head>`.
        assert!(page.contains("</head>\n<body>\n  <div class=\"page-shell\"><main></main></div>"));
    }

    #[test]
    fn a_card_carries_the_shared_chrome() {
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "devops".to_string(),
            tag: "latest".to_string(),
            image: "https://repo.slopkit.dev/agents/devops/tags/latest".to_string(),
            description: "Runs the operator's runbook".to_string(),
            published_at: "2026-10-02T00:00:00.000Z".to_string(),
            ..ArtifactCard::default()
        };
        let html = render_artifact_card(&card);
        // The chrome comes from the shared constants, not a local copy: a brand
        // edit in `rig_core::core::html` reaches this page or this fails.
        assert!(html.contains(crate::core::html::CHROME_CSS));
        assert!(html.contains(crate::core::html::MARK_SLOPKIT));
        assert_eq!(html.matches(":root {").count(), 1, "one token block");
        assert_eq!(html.matches("<linearGradient").count(), 1, "one mark");
        assert!(
            html.starts_with(&shared_card_head("devops · SlopKit Rig")),
            "the card head comes from the shared builder"
        );
        // The header is the shared builder too: the brand, the tagline, and the
        // link home are one owner.
        assert!(html.contains(
            &html::Header::Card {
                tagline: "Rig · agent",
                home: Some(REPO_HOME),
            }
            .render()
        ));
        assert!(html.contains("Runs the operator&#x27;s runbook"));
        assert!(!html.contains("&#39;"));
    }

    #[test]
    fn format_day_slices_iso() {
        assert_eq!(format_day("2026-10-02T00:00:00.000Z"), "2026-10-02");
        assert_eq!(format_day("not-a-date"), "not-a-date");
        // A multibyte char straddling byte 10 must not panic; return unchanged.
        assert_eq!(format_day("2026-10-0ézz"), "2026-10-0ézz");
    }

    #[test]
    fn short_hash_truncates_on_char_boundaries() {
        assert_eq!(
            short_hash(Some("0123456789abcdefghij")),
            "0123456789abcdefgh…"
        );
        assert_eq!(short_hash(None), "");
        assert_eq!(short_hash(Some("short")), "short");
        // Byte 18 falls inside the multibyte tail: fall back to the input.
        let straddling = "aaaaaaaaaaaaaaaaaé";
        assert_eq!(short_hash(Some(straddling)), straddling);
    }

    #[test]
    fn card_renders_expected_markers() {
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "devops".to_string(),
            tag: "latest".to_string(),
            image: "https://repo.slopkit.dev/agents/devops/tags/latest".to_string(),
            published_at: "2026-10-02T00:00:00.000Z".to_string(),
            ..ArtifactCard::default()
        };
        let html = render_artifact_card(&card);
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("devops"));
        assert!(html.contains("SlopKit Rig"));
    }

    #[test]
    fn repo_home_renders_sections() {
        let catalog = RepoCatalog {
            repo: "https://repo.slopkit.dev".to_string(),
            updated_at: "2026-10-02T00:00:00.000Z".to_string(),
            agents: Vec::new(),
            layers: Vec::new(),
        };
        let html = render_repo_home(&catalog);
        assert!(html.contains("No agents published yet."));
        assert!(html.contains("No layers published yet."));
        assert!(html.contains("https://repo.slopkit.dev"));
    }

    fn entry(kind: ImageKind, name: &str) -> RepoCatalogEntry {
        RepoCatalogEntry {
            kind,
            name: name.to_string(),
            latest: "latest".to_string(),
            ..RepoCatalogEntry::default()
        }
    }

    fn catalog(repo: &str) -> RepoCatalog {
        RepoCatalog {
            repo: repo.to_string(),
            updated_at: "2026-10-02T00:00:00.000Z".to_string(),
            agents: vec![entry(ImageKind::Agent, "agency-tester")],
            layers: vec![entry(ImageKind::Layer, "base")],
        }
    }

    #[test]
    fn the_public_repo_home_fills_pull_counts_from_analytics() {
        let html = render_repo_home(&catalog("https://repo.slopkit.dev/"));
        assert!(html.contains(
            "<vk-stat title=\"Pulls\" value=\"&ndash;\" variant=\"outlined\" data-pulls></vk-stat>"
        ));
        assert!(html.contains(
            "<span data-pulls data-kind=\"agent\" data-name=\"agency-tester\" hidden></span>"
        ));
        assert!(html.contains("data-pulls data-kind=\"layer\" data-name=\"base\""));
        assert!(html.contains(&format!("fetch(\"{PULLS_URL}\")")));
        assert!(!html.contains("__PULLS_URL__"));
        assert!(!html.contains("(est.)"), "no estimated counts are left");
    }

    #[test]
    fn a_public_card_counts_its_image_and_each_tag() {
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "agency-tester".to_string(),
            tag: "latest".to_string(),
            repo: "https://repo.slopkit.dev".to_string(),
            versions: vec![crate::core::card::CardVersion {
                tag: "latest".to_string(),
                published_at: "2026-10-02T00:00:00.000Z".to_string(),
                size_bytes: 1,
            }],
            ..ArtifactCard::default()
        };
        let html = render_artifact_card(&card);
        assert!(html.contains(
            "variant=\"outlined\" data-pulls data-kind=\"agent\" data-name=\"agency-tester\" hidden></vk-stat>"
        ));
        assert!(html.contains("<th class=\"pulls-col\">Pulls</th>"));
        assert!(html.contains(
            "<td class=\"muted pulls-col\" data-pulls data-kind=\"agent\" data-name=\"agency-tester\" data-tag=\"latest\"></td>"
        ));
        assert!(html.contains(PULLS_URL));
    }

    /// What a visitor sees of each pull count once the page's own script ran:
    /// `<element> <name or "all">[:<tag>] = <text>`, hidden ones left out.
    /// `counts` is the endpoint's body; `None` is a request that fails.
    fn shown_pulls(html: &str, counts: Option<&str>) -> Vec<String> {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let mut child = Command::new("bun")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/testdata/shown-pulls.mjs"
            ))
            .args(counts)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the page script runs in bun; is it on PATH?");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(html.as_bytes())
            .expect("write the page");
        let output = child.wait_with_output().expect("bun");
        assert!(output.status.success(), "the page script failed");
        serde_json::from_slice(&output.stdout).expect("a JSON list")
    }

    const COUNTS: &str = r#"{"pulls":[
        {"kind":"layer","name":"one","tag":"latest","pulls":1},
        {"kind":"layer","name":"many","tag":"latest","pulls":1200},
        {"kind":"layer","name":"many","tag":"v1","pulls":34},
        {"kind":"agent","name":"zero","tag":"latest","pulls":5}
    ]}"#;

    #[test]
    fn the_catalog_shows_a_count_from_the_first_pull_on() {
        let catalog = RepoCatalog {
            repo: "https://repo.slopkit.dev".to_string(),
            layers: ["zero", "one", "many"]
                .map(|name| entry(ImageKind::Layer, name))
                .to_vec(),
            ..RepoCatalog::default()
        };
        let html = render_repo_home(&catalog);
        assert_eq!(
            shown_pulls(&html, Some(COUNTS)),
            [
                "vk-stat all = 1,240",
                "span one = 1 pull",
                "span many = 1,234 pulls"
            ]
        );
        // Not loaded: the total keeps its dash and no entry shows anything.
        assert_eq!(shown_pulls(&html, None), ["vk-stat all = \u{2013}"]);
        assert!(shown_pulls(&html, Some(r#"{"pulls":[]}"#)).is_empty());
    }

    #[test]
    fn a_card_shows_a_count_from_the_first_pull_on() {
        let page = |name: &str| {
            render_artifact_card(&ArtifactCard {
                kind: ImageKind::Layer,
                name: name.to_string(),
                tag: "latest".to_string(),
                repo: "https://repo.slopkit.dev".to_string(),
                versions: ["latest", "v1", "v0"]
                    .map(|tag| crate::core::card::CardVersion {
                        tag: tag.to_string(),
                        published_at: "2026-10-02T00:00:00.000Z".to_string(),
                        size_bytes: 1,
                    })
                    .to_vec(),
                ..ArtifactCard::default()
            })
        };
        // `shown_pulls` takes these two rules as given: `vk-stat` sets its own
        // `display`, so `hidden` alone does not hide it.
        for rule in [
            "vk-stat[hidden] { display: none; }",
            ".ver-table:not(.has-pulls) .pulls-col { display: none; }",
        ] {
            assert!(page("zero").contains(rule), "{rule}");
        }
        // No pulls at all: no stat, and no Pulls column either.
        assert!(shown_pulls(&page("zero"), Some(COUNTS)).is_empty());
        assert!(shown_pulls(&page("many"), None).is_empty());
        // A tag without pulls leaves its cell empty.
        assert_eq!(
            shown_pulls(&page("one"), Some(COUNTS)),
            [
                "vk-stat one = 1",
                "th = Pulls",
                "td one:latest = 1",
                "td one:v1 = ",
                "td one:v0 = "
            ]
        );
        assert_eq!(
            shown_pulls(&page("many"), Some(COUNTS)),
            [
                "vk-stat many = 1,234",
                "th = Pulls",
                "td many:latest = 1,200",
                "td many:v1 = 34",
                "td many:v0 = "
            ]
        );
    }

    #[test]
    fn another_repository_shows_no_pull_counts() {
        let html = render_repo_home(&catalog("https://repo.example.com"));
        assert!(!html.contains("data-pulls"));
        assert!(!html.contains("Pulls"));
        assert!(!html.contains(PULLS_URL));

        let card = ArtifactCard {
            kind: ImageKind::Layer,
            name: "base".to_string(),
            tag: "latest".to_string(),
            repo: "s3://private-bucket".to_string(),
            ..ArtifactCard::default()
        };
        let html = render_artifact_card(&card);
        assert!(!html.contains("data-pulls"));
        assert!(!html.contains(">Pulls</th>"));
        assert!(!html.contains(PULLS_URL));
    }
}

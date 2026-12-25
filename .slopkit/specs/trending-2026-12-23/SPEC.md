# Trending port: ponytail and diagram-design layers

Status: ready (kit::spec). Scope: add two opt-in layers that port skills
trending on GitHub this week. `layers/ponytail` pins the ponytail coding and
review skills from `DietrichGebert/ponytail` (MIT), so an agent can make the
smallest complete change and review a diff or a whole repo against a fixed
checklist. `layers/diagram-design` pins the diagram-design skill from
`cathrynlavery/diagram-design` (MIT) with the Python and headless browser its
check and export scripts need, plus its stdio MCP server, so an agent can draw
an architecture, sequence or flow diagram as one HTML + SVG file, check its
geometry and export it to PNG. Each layer gets a demo agent on a free
OpenRouter model and a recorded proof run.

## Problem Statement

**ponytail.** Rig agents have no rule set that pushes them toward the smallest
change. The pinned skills cover planning (`executing-plans`), asking for a
review (`requesting-code-review`), security (`security-and-hardening`) and
prose (`unslop`), but nothing tells a coding agent to reuse what the repo
already has before writing new code, to skip unrequested options, or to leave
one test on risky new logic. Nothing gives a reviewer agent an ordered
checklist (correct, safe, holds under load, tested, fast, lean) with the rule
that every finding names a concrete failing case. A rig reviewer today writes
an unstructured review, and a rig coder adds wrappers and config nobody asked
for.

**diagram-design.** When an agent has to explain an architecture, a migration
or a request flow in an MR, a spec or a doc page, it can only write Mermaid or
ASCII. Nothing in `layers/` (rig or agency) draws a diagram file, and nothing
checks one: overlapping labels, connectors that end in empty space and text cut
off at the viewBox edge go unnoticed because a headless agent cannot look at
the result. diagram-design writes self-contained HTML + SVG across 54 diagram
types and ships `self_check.py` and `verify_geometry.py`, which report each
defect with the measured overlap and the move that fixes it, so the agent can
fix the file without seeing it. Its `export_png.py` renders a PNG an agent can
attach to an MR. It also has an explicit unattended mode: with nobody to answer
its first-run style question, it uses the default skin and says so.

## Solution

### `layers/ponytail`

- **Skills.** Pin four skill directories from `DietrichGebert/ponytail` at one
  rev (see Implementation Decisions):
  - `ponytail`: the coding rules, levels `lite`, `full` (default), `ultra`.
  - `ponytail-review`: review of a diff, branch or files; report only, changes
    no code.
  - `ponytail-audit`: the same checklist over a whole repo; report only.
  - `ponytail-debt`: lists `shortcut:` comments with `git grep` and
    `git blame`.
  Each directory holds only a `SKILL.md`. Do not pin `ponytail-gain`,
  `ponytail-help` or `ponytail-task-to-pr` (see Out of Scope).
- **Compose.** `layers.git`: `ponytail-review` and `ponytail-debt` run `git
  diff`, `git grep` and `git blame`.
- **Packages.** None beyond the composed layers.
- **Always-on rules.** Upstream turns the rules on for every turn with a JS
  plugin (`.opencode/plugins/ponytail.mjs`) and Node hooks
  (`hooks/ponytail-activate.js`, `hooks/ponytail-instructions.js`). Rig does
  not run those. Instead `files."AGENTS.md"` (mergeable) carries one line that
  tells the agent to apply the `ponytail` skill at `full` level to coding work
  and `ponytail-review` to reviews.
- **Commands.** Claude Code already exposes each pinned skill as
  `/<skill-name>`, so ship no `.claude/commands/` files. For OpenCode, ship the
  upstream `.opencode/command/{ponytail,ponytail-review,ponytail-audit,ponytail-debt}.md`
  as layer `files` at the same relative paths, sourced from the pinned tree
  (not copied into this repo).
- **Hooks, MCP, secrets, egress.** None.

### `layers/diagram-design`

- **Skill.** Pin `skills/diagram-design` from `cathrynlavery/diagram-design`.
  The directory is 6.9 MB: `SKILL.md`, `references/` (81 files, loaded on
  demand), `assets/` (example HTML) and `scripts/` (12 Python helpers).
- **Packages.**
  - `pkgs.python3.withPackages (ps: [ ps.playwright ])`. `self_check.py`,
    `verify_geometry.py`, `export_svg.py` and the four `*_extract.py` importers
    use only the standard library; `export_png.py` and `export_pdf.py` import
    `playwright.sync_api` and call `playwright.chromium.launch()`.
  - Do not compose `layers.python`: it puts a plain `python3` on `PATH`, which
    cannot import `playwright`. Declare this layer's interpreter instead.
- **Browser.** `pkgs.playwright-driver.browsers.override { withFirefox = false;
  withWebkit = false; withFfmpeg = false; }`, keeping Chromium and the Chromium
  headless shell. Point Playwright at it with two env defaults declared the way
  `layers/hunt` declares `HUNT_SDK` (a non-required `secrets` entry with
  `default`):
  - `PLAYWRIGHT_BROWSERS_PATH` = the browsers store path
  - `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS` = `"true"`
  Do not compose `layers.chromium` or `layers."agent-browser"`: Playwright
  launches the browser revision its driver pins, not a system Chromium.
- **MCP.** `mcp."diagram-design"`, stdio:
  `command` = the layer's Python interpreter,
  `args` = `[ "${src}/skills/diagram-design/scripts/mcp_server.py" ]`, where
  `src` is `pkgs.fetchFromGitHub` with the same `rev` and `hash` as the skill
  pin (one store path for both). The server has no third-party dependencies and
  offers three tools on an HTML file the agent wrote: `check` (both checkers),
  `render` (scratch PNG, needs Playwright) and `export` (SVG, PNG or PDF beside
  the source).
- **Commands.** Ship the upstream `commands/export-diagram.md` and
  `commands/import-{mermaid,drawio,excalidraw,plantuml}.md` as
  `.claude/commands/<name>.md` and `.opencode/command/<name>.md`, sourced from
  the pinned tree. Their relative links (`../skills/diagram-design/...`) point
  at the upstream layout; the skill lands at `~/skills/diagram-design`, and the
  command text names the reference by that path, which the agent can open.
  Do not ship `doctor.md` or `profile.md` (see Out of Scope).
- **Egress.** `sandbox.network.allow`: `fonts.googleapis.com` and
  `fonts.gstatic.com`. The example diagrams link Google Fonts; without them the
  render step falls back to local fonts, which changes text widths and so the
  geometry the agent is judging.
- **Files.** `files."AGENTS.md"` (mergeable), one line: draw diagrams with the
  `diagram-design` skill, run its checks before handing a file over, and in an
  unattended session take the default skin and say so.
- **Hooks, secrets.** None.

### OpenRouter model

Add `z-ai/glm-5.3:free` to `layers/openrouter`'s model list (name "GLM 5.3
(OpenRouter, free)"). On 2026-12-23 `https://openrouter.ai/api/v1/models` listed
it with prompt and completion price `0`, `tools` in `supported_parameters`, and
a 1,048,576-token context. Both demo agents set it as their model.

## Delivery shape

- **Size:** small (two layers, two demo agents, two bundled checks, one model
  line; no engine change).
- **Shape:** one `kit::task` per layer. The layers share nothing but the
  OpenRouter model line; land that line in whichever task merges first, and the
  second task rebases onto it.
- **Rationale:** the diagram-design task carries the Playwright browser closure
  and its proof run; a problem there should not hold back ponytail, which is
  Markdown only.

## Acceptance

- Each of `layers/ponytail` and `layers/diagram-design` has `default.nix`,
  `flake.nix` (thin `layer = import ./default.nix`, like
  `layers/worktrunk/flake.nix`) and a one-line mergeable `AGENTS.md`.
- Root `flake.nix` `bundledChecks` gains:
  - `bundled-ponytail-layer`: compose is exactly `git`; four skills, names
    `ponytail`, `ponytail-review`, `ponytail-audit`, `ponytail-debt`, each with
    `repo = "DietrichGebert/ponytail"`, the `rev` below and `skill` equal to
    its name.
  - `bundled-diagram-design-layer`: packages non-empty; exactly one skill,
    `diagram-design`, `repo = "cathrynlavery/diagram-design"`, the `rev`
    below, `skill = "diagram-design"`; an `mcp."diagram-design"` entry whose
    args end in `scripts/mcp_server.py`.
  - `bun run test:nix` (`nix flake check`) passes.
- A materialized agent composing `diagram-design` has
  `skills/diagram-design/SKILL.md`, `skills/diagram-design/scripts/self_check.py`
  and `skills/diagram-design/references/`. In its environment
  `python3 -c 'import playwright.sync_api'` exits 0, and `export_png.py` renders
  the upstream `assets/example-architecture.html` to a non-empty PNG with no
  network.
- A materialized agent composing `ponytail` has `skills/ponytail*/SKILL.md` for
  all four skills and `.opencode/command/ponytail-review.md`.
- Demo agents `agents/ponytail-demo` and `agents/diagram-design-demo` each
  compose their layer with `opencode` and `openrouter`, and set the model to
  `openrouter/z-ai/glm-5.3:free`. `ponytail-demo` also composes `python` for the
  seeded repo below.
- **Proof video**, one per demo agent. Record with `asciinema rec`, commit the
  cast to `docs/recordings/<name>-demo.cast`, render it with `agg` to a GIF and
  attach the GIF to the MR. `OPENROUTER_API_KEY` comes from secretspec; if the
  session has no key, ask a human on the MR (`mr_ask_human`) instead of skipping
  the proof. The recording must show the skill loading and its output, not only
  a build:
  - `rig run ponytail-demo "Create a git repo with a Python module that sums a
    CSV column through a configurable ReaderFactory class and a plugin registry,
    and commit it. Then use the ponytail-review skill on the last commit, and
    apply its Must fix findings with the ponytail skill. Show the final diff."`
    The cast shows the `ponytail-review` report (`What this change does:`,
    numbered findings, `Verdict:`) and a smaller diff after the fix.
  - `rig run diagram-design-demo "Use the diagram-design skill to draw an
    architecture diagram of a web app: browser, API, Postgres, Redis cache and a
    background worker. Run the check tool of the diagram-design MCP server, fix
    every finding, then export a PNG."` The cast shows the skill loading, the
    `check` findings (or an empty result), and the exported `.png` path.
- No shipped agent other than the two demos composes `ponytail` or
  `diagram-design`.

## Implementation Decisions

### Pins

Computed with `pkgs.fetchFromGitHub` over the full tree at each rev (the same
SRI hash covers every skill directory in the repo):

| layer | repo | rev | hash | skill |
|---|---|---|---|---|
| ponytail | `DietrichGebert/ponytail` | `c01848810e995f356b91dfcf5d1d24fa8c5dda67` | `sha256-HEOaEVuNmyjMYNSpZwHJxjfgYRbBqvaqqzYOs4zl7g8=` | `ponytail`, `ponytail-review`, `ponytail-audit`, `ponytail-debt` |
| diagram-design | `cathrynlavery/diagram-design` | `aadb0331b392a43329d6bae45f5976e22a519a24` | `sha256-rWbYda9aQUssgVOplubY/MIyKg6yhypVV5dS2iOspgA=` | `diagram-design` |

All five skill directories sit under `skills/` upstream, so `skill` is the bare
name and `modules/agent/skill-src.nix` finds `skills/<skill>` first. For a later
bump, rerun the pin and change `rev` and `hash` together.

### nixpkgs (rig's lock, `23bf3288d87fd6d46b0f2ef6e7050b770839f5d6`)

| attribute | version checked |
|---|---|
| `python3` | 3.14.10 |
| `python3Packages.playwright` | 1.65.3 |
| `playwright-driver` | 1.65.2 |
| `playwright-driver.browsers` | `playwright-browsers`; override args `withChromium`, `withChromiumHeadlessShell`, `withFirefox`, `withWebkit`, `withFfmpeg`, `fontconfig_file` |
| `opencode` | 2.5.1 |
| `asciinema` | 3.2.1 |
| `agg` | 2.5 |

`python3Packages.playwright` (1.65.3) and `playwright-driver` (1.65.2) differ in
patch version. nixpkgs builds the Python package against that driver; the
materialize check (`export_png.py` renders a PNG) is what proves the browser
revision matches. If it does not, use `python3Packages.playwright.passthru.browsers`
if present, otherwise report the mismatch on the MR.

### Where files land

- `layers/ponytail/{default.nix,flake.nix,AGENTS.md}`
- `layers/diagram-design/{default.nix,flake.nix,AGENTS.md}`
- `agents/ponytail-demo/default.nix`, `agents/diagram-design-demo/default.nix`
- `docs/recordings/ponytail-demo.cast`, `docs/recordings/diagram-design-demo.cast`
- Layer `files` targets (relative to the session home, as in
  `layers/opencode/files.nix` and `layers/worktrunk`):
  `.opencode/command/<name>.md` (OpenCode) and `.claude/commands/<name>.md`
  (Claude Code, diagram-design only). Upstream ponytail ships OpenCode commands
  under `command/` (singular); confirm OpenCode 2.5.1 reads that directory in the
  materialize check, and use `commands/` if it does not.
- Skills land at `~/skills/<name>`, which OpenCode reads (`skills = [ "~/skills" ]`)
  and which rig links into `.claude/skills`, `.config/opencode/skills` and
  `.agents/skills`.

### Licence

- `DietrichGebert/ponytail`: MIT (repo `LICENSE`; `skills/ponytail/SKILL.md`
  also says `license: MIT`).
- `cathrynlavery/diagram-design`: MIT. `THIRD_PARTY_LICENSES.md` lists bundled
  icons under MIT (Tabler Icons, log-z/logos) and CC0-1.0 (Simple Icons); all
  are permissive and fetched, not vendored, so nothing changes in rig's licence
  notices.

## Testing Decisions

Prove what an agent gets: the composed declarations, the materialized files,
and that the diagram scripts run. Do not assert upstream skill text.

- Root `flake.nix`: the two `bundled-*-layer` checks in Acceptance.
- `modules/agent/flake.nix` `checks`: a `diagram-design-layer` check that
  materializes base + `diagram-design`, asserts the skill files, runs
  `python3 skills/diagram-design/scripts/self_check.py` on
  `skills/diagram-design/assets/example-architecture.html` (exit 0), and runs
  `export_png.py` on it to a temp PNG with `PLAYWRIGHT_BROWSERS_PATH` set
  (non-empty file). The Nix sandbox has no network, which also proves the render
  does not need Google Fonts to succeed.
- Same file: a `ponytail-layer` check asserting the four `SKILL.md` files and the
  OpenCode command files exist.
- The MCP server: pipe `{"jsonrpc":"2.0","id":1,"method":"tools/list"}` into the
  layer's `command` + `args` and assert the reply names `check`, `render` and
  `export`.
- The proof videos are the end-to-end test with a model; no flake check calls
  OpenRouter.

## Out of Scope

- `ponytail-task-to-pr`: it opens a GitHub PR with `gh` and runs up to ten review
  rounds, each in a fresh subagent that posts inline comments. Slopkit's
  pipeline already owns branches, MRs and review rounds on GitLab, and rig has no
  subagent type to start the fresh reviewers.
- `ponytail-gain` (prints the upstream benchmark numbers) and `ponytail-help`
  (lists upstream install commands): no use to an agent.
- ponytail's Node hooks (`hooks/*.js`: mode tracker, statusline, subagent
  injection) and its OpenCode plugin. The mergeable `AGENTS.md` line replaces the
  always-on injection; level switching by `/ponytail lite|ultra` still works
  through the skill text.
- diagram-design `commands/doctor.md` (checks Claude marketplace, Cowork and Pi
  install channels rig does not use) and `commands/profile.md` (brand onboarding
  that fetches a customer website and asks questions).
- diagram-design `scripts/report_issue.py` (files GitHub issues on the upstream
  repo after human approval).
- The repo-checkout-only helpers (`scripts/verify-*.py`, `lint-*`, `build-*`
  at the upstream repo root). The skill says not to call them from a skill
  directory.
- Adding either layer to any shipped agent.

## Further Notes

Scan on 2026-12-23: 601 repos searched, 126 skipped (forks, archived, awesome
lists, non-permissive or missing licences, or already pinned by rig or agency),
15 candidates. This was the first snapshot, so every candidate is "first sight"
and its score is stars over repo age, not star velocity; later runs will rank
by velocity. Rejected candidates:

- `morluto/rea`: most of its skills are for developing REA itself; the
  user-facing one drives native disassemblers (Hopper) that are not in nixpkgs.
- `garrytan/gstack`: the `careful` destructive-command guard is the part worth
  porting, but it is a 2,150-line Claude-specific hook that answers `ask` (needs
  a human at the keyboard) and depends on gstack's bun helpers; the review panel
  needs the gstack bun toolchain and a second model. Revisit the guard alone as
  a `tool.before` hook with deny semantics.
- `Leonxlnx/taste-skill`: frontend art direction; overlaps `pbakaus/impeccable`,
  which rig already pins.
- `thedotmack/claude-mem`: session memory; rig's `memory` and
  `memory-services` layers cover it.
- `paperclipai/paperclip`, `nexu-io/open-design`: apps, not skills to port.
- `tt-a1i/archify`: interactive diagrams; overlaps diagram-design, which needs
  only Python and a headless browser.
- `heygen-com/hyperframes`: HTML-to-video editing; needs Node 22, a browser and
  ffmpeg, and its value is in the HyperFrames Studio app. Worth a look later for
  rendering demo videos.
- `KnowifyLab/Understand-Anything`: 12 subagents and an interactive dashboard;
  rig has no subagent type and the output is a GUI.
- `career-ops-hq/career-ops`: job search; outside the agents slopkit runs.
- `mvanhorn/last30days-skill`: social search across Reddit, X, TikTok and
  others; needs accounts and API keys slopkit does not have.
- `blader/humanizer`: removes AI tells from text; `layers/unslop` already does.
- `shanraisshan/claude-code-best-practice`: example configs (weather and time
  demo agents), not reusable skills.

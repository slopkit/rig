# Trending port: archify layer

Status: ready (kit::spec). Scope: add one opt-in layer, `layers/archify`, that
ports two skills from Archify (`tt-a1i/archify`, Apache-2.0), which is trending
on GitHub this week: the core `archify` skill, a dependency-free Node CLI that
renders validated, standalone HTML diagrams from a JSON description and runs a
static code analysis of a repository (as shipped, for JavaScript/TypeScript,
Python, Java and Kotlin), and `archify-pr`, which turns a branch,
diff or merge request into diagrams of what changed. The layer ships both skill
directories at one pin, a wrapper package that runs the CLI and its stdio MCP
server on `nodejs_26`, a Chromium for the CLI's headless browser check, and the
settings a headless session needs (no update check, no Chrome sandbox). With
it, a reviewer or documenter agent can pin a merge request's base and head,
get a static receipt of what the change touches, and build an offline pack of
diagram views to read or attach, with no GUI and no network. The layer gets a
demo agent on a free OpenRouter model and a recorded proof run.

## Problem Statement

When a rig agent reviews or describes a merge request, it reads the diff file
by file and writes prose. Nothing in rig's or agency's `layers/` maps a change
onto the code structure around it: which modules it touches, what imports them,
whether it adds an import cycle or a hub, which existing checks cover the
touched code. A reviewer on a 30-file MR has to rebuild that picture in its
context every time, and the human reading the review gets none of it.

`layers/diagram-design` (spec `trending-2026-12-23`) does not cover this. It
draws a diagram the model describes and checks the drawing's geometry; it never
reads the repository. Archify's PR path starts from the code:

- `archify pr preflight --repo-root <repo> --base <ref> --json` pins the base
  and head SHAs, scans the touched files and returns a receipt
  (`checksTouched`, `blindSpots`, `overallVerdict`, a `materiality` filter
  that says whether a diagram is worth offering) with the disclaimer "Static
  checks on pinned changes only. Runtime behavior has not been verified."
- `archify code-analysis prepare <repo> --out <dir> --base <sha> --head <sha>`
  parses the repository with one of eight adapters and runs coupling and
  complexity rules (`coupling/import-cycle`, `coupling/hub`,
  `coupling/internal-leak`, `complexity/function`, and others). At `4e9bcf34`
  four languages need no external tool or `npm install`: JS/TS uses
  `archify/modules/code-analysis/vendor/typescript.cjs`, Java uses the parsers
  bundled in `vendor/deps.cjs` (java-parser, chevrotain, xmldom), Python uses
  the Pyright-derived parser compiled into `extract/py/analyze.mjs` (sources in
  `extract/py/upstream/`), and Kotlin uses a parser in plain JS under
  `extract/kotlin/`. `vendor/` holds only `typescript.cjs`, `deps.cjs` and
  `LICENSES.txt`. The other adapters spawn tools the layer does not compose:
  Go runs `go`, Rust runs `cargo`/`rustc`, C/C++ runs Python with matching
  clang bindings and `libclang` against `compile_commands.json`, and Java's
  optional `java.semantic` binding runs `java` (JDK 17+). As shipped, the layer
  analyses JS/TS, Python, Java (source-level) and Kotlin; the rest fail with a
  diagnostic naming the missing tool.
- `archify pr validate` and `archify pr build <pr-pack.json> --out-dir <dir>
  --platform gitlab` turn a manifest the model writes into pinned
  `views/<id>.json` and offline `views/<id>.html`, with change marks on the
  architecture, workflow, sequence, ERD or lifecycle view.
- `archify finalize <type> <input.json> <out.html> --browser-check` validates
  the input against its schema, renders, and checks the result in headless
  Chrome, returning each failure as a diagnostic with `supportedFixes` and a
  `nextAction`, so an agent that cannot see the page can still repair it.

The 2026-12-30 run rejected Archify because "diagrams and PR walkthroughs
overlap `diagram-design`". That holds for hand-authored diagrams, which is why
this port is aimed at the PR path and the code analysis, the two things
`diagram-design` does not do.

## Solution

### `layers/archify`

- **Skills.** Pin two directories from `tt-a1i/archify` at one rev (see
  Implementation Decisions):
  - `archify` (`skill = "archify"`; there is no `skills/archify`, so
    `modules/agent/skill-src.nix` takes the second branch and copies
    `archify/` from the repo root). 814 files, 29 MB: `SKILL.md` (247
    lines), `bin/archify.mjs` and its modules, `references/`, `schemas/`,
    `renderers/`, `examples/`, `mcp/server.mjs` and
    `modules/code-analysis/` with its vendored parsers. Pin the whole
    directory; the CLI reads its own tree by relative path.
  - `archify-pr` (`skill = "archify-pr"`): `SKILL.md`,
    `references/pr-workflow.md` and `bin/archify-pr.mjs`, a wrapper that
    forwards every command to the core CLI. It checks `ARCHIFY_BIN` first;
    when that is unset it tries the sibling `<skill root>/../archify/bin/archify.mjs`
    and then the global skill directories under `~/`. Both skills land side by
    side under `~/skills/`, so the sibling lookup works; `ARCHIFY_BIN` is still
    set (below) so it does not depend on the layout.
  Do not pin the repo's `.agents/skills/*` (see Out of Scope).
- **Packages.**
  - An `archify` wrapper package (`pkgs.runCommand` with `makeWrapper`, the
    same pattern as `diagram-design-python`): `bin/archify`,
    `bin/archify-pr` and `bin/archify-mcp`, each `nodejs_26` running
    `${src}/archify/bin/archify.mjs`, `${src}/archify-pr/bin/archify-pr.mjs`
    and `${src}/archify/mcp/server.mjs`, with `--set-default` for the four
    settings below, plus `share/archify -> ${src}`. The root links this
    package through `/bin`, and the package refers to the pinned tree and
    the browsers store, so both ride in the root's closure on runners that
    copy only the closure.
  - The Chromium the browser check launches:
    `pkgs.playwright-driver.browsers.override { withFirefox = false;
    withWebkit = false; withFfmpeg = false; withChromiumHeadlessShell =
    false; }`. Resolve the executable as
    `${browsers}/chromium-${pkgs.playwright-driver.browsersJSON.chromium.revision}/chrome-linux${if pkgs.stdenv.hostPlatform.isAarch64 then "-arm64" else "64"}/chrome`
    instead of writing the revision by hand (it is `1255` at rig's lock). The
    directory name comes from the locked nixpkgs Playwright Chromium: it uses
    `chrome-linux64` on `x86_64-linux` and `chrome-linux-arm64` on
    `aarch64-linux`, and the root flake builds both systems.
  - `pkgs.procps`: the CLI calls `ps` to stop a Chrome it started.
- **Compose.** `layers.node` (the skills tell the model to run
  `node <skill root>/bin/archify.mjs`, so `node` must be on `PATH`) and
  `layers.git` (preflight, code analysis and `archify changes` run `git`).
  Do not compose `layers.chromium`: it builds from source and has
  `publish = false`, which would drop this layer from `rig publish --all`.
- **Platform.** Supports `x86_64-linux` and `aarch64-linux`, the two systems
  the root flake builds. The Chromium directory is picked per host platform
  (above), and the checks are not gated: `nix flake check` builds them on both.
  Every run recorded below is on `x86_64-linux`; the aarch64 path differs only
  in the `chrome-linux-arm64` directory at the same revision.
- **Settings.** Non-secret, non-required `secrets` entries with defaults, the
  way `layers/diagram-design` declares `PLAYWRIGHT_BROWSERS_PATH`, so direct
  `node …/archify.mjs` calls get the same values as the wrappers:
  - `ARCHIFY_BIN = "${src}/archify/bin/archify.mjs"` for `archify-pr`.
  - `ARCHIFY_CHROME` = the Chromium path above, with the directory for the
    host platform (`chrome-linux64` or `chrome-linux-arm64`). Without it the
    CLI looks for `google-chrome`, `chromium` or `chromium-browser` on `PATH`
    and finds none.
  - `ARCHIFY_CHROME_NO_SANDBOX = "1"`: Chrome's own sandbox needs user
    namespaces the session sandbox does not give it.
  - `ARCHIFY_UPDATE_CHECK_DISABLED = "1"`: otherwise `finalize` and
    `deliver` start a background check against Archify's release feed and
    the receipts carry an update notice the skill tells the model to repeat
    to the user. A pinned skill is updated by moving the pin.
- **MCP.** `mcp.archify`: `command = "${archify}/bin/archify-mcp"`, no args,
  `env = { }`. Upstream's stdio server (protocol `2024-11-05` and
  `2025-03-26`) lists eight tools: `archify_get_template`,
  `archify_validate`, `archify_render`, `archify_finalize`,
  `archify_export_excalidraw`, `archify_code_analysis`,
  `archify_story_pptx`, `archify_compare`. The wrapper's defaults also hold
  when a harness starts the server without the session env.
- **Egress.** None added. Everything above ran with no network. Rendered
  HTML names only `www.w3.org` namespaces and licence and project URLs in
  text; it loads no web fonts.
- **Files.** `files."AGENTS.md"` (mergeable), one line:
  `To explain or review a branch, diff or merge request, use the archify-pr skill: pin base and head with git merge-base, take code analysis only on JS/TS, Python, Java or Kotlin repos (Go, Rust and C/C++ adapters need toolchains this layer does not ship), stop at the local pack (pr build), and never run pr attach without --dry-run unless the task says to publish; run archify finalize with --browser-check until it passes before handing over any diagram.`
- **Agents, commands, hooks.** Upstream has no subagents, slash commands or
  hooks for these skills. `archify/skill-release.json` and
  `.claude-plugin/` are install metadata for skills.sh and the Claude Code
  marketplace; rig does not need them.

### OpenRouter model

No change. `z-ai/glm-5.3:free` is already in `layers/openrouter`'s model list.
On 2026-12-31 `https://openrouter.ai/api/v1/models` still listed it with prompt
and completion price `0`, `tools` in `supported_parameters` and a
1,048,576-token context.

## Delivery shape

- **Size:** small. One layer, one wrapper package, one demo agent, one bundled
  check, one materialize check; no runtime behaviour change.
- **Shape:** one `kit::task`.
- **Rationale:** two skill pins, one wrapper, one browsers store and four
  settings, the same shape as `layers/diagram-design`. The work is in the
  closure (wrapper references) and the proof run.

## Acceptance

- `layers/archify` has `default.nix`, `flake.nix` (thin
  `layer = import ./default.nix`, like `layers/worktrunk/flake.nix`) and the
  one-line mergeable `AGENTS.md` above.
- Root `flake.nix` `bundledChecks` gains `bundled-archify-layer`, asserting:
  - compose names are exactly `git` and `node`; packages non-empty;
  - exactly two skills, in this order:
    `{"hash":"sha256-C0Yb7zYgXixvi1eLycMShmhcDoJ24T1AAUq9HgfBS70=","name":"archify","repo":"tt-a1i/archify","rev":"4e9bcf344738873b4ae4601aee8be5a47262ddfa","skill":"archify"}`
    and
    `{"hash":"sha256-C0Yb7zYgXixvi1eLycMShmhcDoJ24T1AAUq9HgfBS70=","name":"archify-pr","repo":"tt-a1i/archify","rev":"4e9bcf344738873b4ae4601aee8be5a47262ddfa","skill":"archify-pr"}`;
  - `attrNames mcp` is `["archify"]` and its command ends in
    `/bin/archify-mcp`;
  - `attrNames secrets` is
    `["ARCHIFY_BIN","ARCHIFY_CHROME","ARCHIFY_CHROME_NO_SANDBOX","ARCHIFY_UPDATE_CHECK_DISABLED"]`,
    none required, the last two defaulting to `1`, and `ARCHIFY_CHROME`'s
    default ends in `chromium-<revision>/chrome-linux64/chrome` on
    `x86_64-linux` and `chrome-linux-arm64/chrome` on `aarch64-linux`;
  - the `archify-demo` root's closure contains the pinned source and the
    browsers store (as `bundled-diagram-design-layer` checks with
    `closureInfo`);
  - the only agent that composes `archify` is `archify-demo`.
  `bun run test:nix` (`nix flake check`) passes.
- Root `flake.nix` `bundled-ponytail-layer`'s `onFreeModel` list gains
  `archify-demo`
  (`archify-demo,cinetic-demo,diagram-design-demo,marketing-skills-demo,pile-demo,ponytail-demo`),
  since `archify-demo` also defaults to `openrouter/z-ai/glm-5.3:free`; without
  this its assertion fails.
- `modules/agent/flake.nix` defines `archifyMat = engine.materializeAgent { … }`
  with `layerModules` holding `base`, `git`, `node`, `archify`, `opencode`
  and `openrouter`, and `agentModule = import ../../agents/archify-demo/default.nix`,
  the same shape as `marketingSkillsMat`. The materialized demo has
  `skills/archify/SKILL.md`, `skills/archify/bin/archify.mjs`,
  `skills/archify/mcp/server.mjs`, `skills/archify-pr/SKILL.md` and
  `skills/archify-pr/bin/archify-pr.mjs`, and its MCP config for both Claude
  Code and OpenCode names `archify`.
- Demo agent `agents/archify-demo` composes `archify`, `opencode` and
  `openrouter`, and sets `models.default = "openrouter/z-ai/glm-5.3:free"`.
- **Proof video.** Record with `asciinema rec`, commit the cast to
  `docs/recordings/archify-demo.cast`, render it with `agg` to a GIF and
  attach the GIF to the MR. `OPENROUTER_API_KEY` comes from secretspec; if the
  session has no key, ask a human on the MR (`mr_ask_human`) instead of
  skipping the proof. Rig sets no git `user.name` or `user.email` in a session
  and the layer sets none, so the prompt has the model configure the repo
  before its first commit. Prompt:
  `rig run archify-demo "In /workspace/shop create a git repo with a small TypeScript service on main: git init -b main, git config user.name archify-demo, git config user.email archify-demo@example.test, then write src/ledger.ts and src/api.ts that imports it and commit. Then on branch feat add src/refunds.ts that imports ledger.ts and is called from api.ts, and commit. Use the archify-pr skill to explain branch feat against main: run pr preflight, run code-analysis prepare with the full base and head SHAs, write the pr-pack manifest, then pr validate and pr build with --platform gitlab. Run archify finalize with --browser-check on the architecture view until it passes. Tell me what the change touches and list the files the pack wrote."`
  The cast must show the skill loading, `pr preflight` returning pinned SHAs,
  `code-analysis prepare` reporting the analysed files, `pr build` writing
  `views/*.html`, a `finalize` receipt with all four gates (`validate`,
  `deliver`, `check`, `browser-check`) at `pass`, and the model's summary.
  No `pr attach` and no update notice.
- No shipped agent other than `archify-demo` composes `archify`.

## Implementation Decisions

### Pin

| layer | repo | rev | hash | skill |
|---|---|---|---|---|
| archify | `tt-a1i/archify` | `4e9bcf344738873b4ae4601aee8be5a47262ddfa` (`main`, 2026-12-29, skill `version: "3.5"`, package `3.5.0`) | `sha256-C0Yb7zYgXixvi1eLycMShmhcDoJ24T1AAUq9HgfBS70=` | `archify` |
| archify | `tt-a1i/archify` | same | same | `archify-pr` |

One fetch serves both skills, the wrapper and the MCP server: define
`pin = { repo; rev; hash; }` and `src = pkgs.fetchFromGitHub { … }` once, as
`layers/diagram-design/default.nix` does, and bump rev and hash together.

### nixpkgs (rig's lock, `23bf3288d87fd6d46b0f2ef6e7050b770839f5d6`)

| attribute | version checked | notes |
|---|---|---|
| `nodejs_26` | 26.15.0 | wrapper runtime, also via `layers.node`; Archify needs `>=18` |
| `playwright-driver` | 1.65.2 | `browsersJSON.chromium.revision` = `1255` |
| `gitMinimal` | (via `layers.git`) | `git` 2.56.1 at the lock |
| `procps` | 4.0.7 | `ps` |
| `opencode` | (demo harness, unchanged) | |
| `asciinema` | 3.2.1 | proof recording |
| `agg` | 2.5 | cast to GIF |

### What was run on 2026-12-31

On x86_64-linux with `nodejs_26` 26.14.0 and the Playwright Chromium-only store
(revision 1248) from the host's nixpkgs, which is a little older than rig's
lock; the developer repeats the browser check at the lock's revision 1255.
Temp `HOME`, `ARCHIFY_UPDATE_CHECK_DISABLED=1`:

- `archify doctor`: every runtime, renderer, schema and example `[ok]`,
  "Archify is ready".
- On a two-commit TypeScript repo (`main`, then `feat` adding `src/b.ts` that
  imports `src/a.ts`), `archify-pr pr preflight --repo-root . --base main
  --json` (via the wrapper, which found the core as its sibling) returned
  `ok: true`, both SHAs pinned and `overallVerdict: "static-clean"`.
  `archify-pr --review-guide` printed the core's `references/pr-review.md`.
- `archify code-analysis prepare . --out ../ca --language ts --base <sha>
  --head <sha>`: 2 files analysed with adapter `typescript@5.9.3`, six
  coupling and complexity rules run, `analysis/repo.analysis.html` written.
  Short SHAs are refused (`pr/commit-invalid`); the AGENTS.md line and the
  skill's own `git merge-base` step cover that.
- With Node 26.15.0 and no Go, JDK, Rust or Python toolchain on `PATH`,
  `archify code-analysis check <fixture> --language <lang> --out … --fail-on never`
  completed on the upstream fixtures for `ts` (5 files), `py` (parse failure on
  `broken.py` reported, 3 leads), `java` (8 files) and `kotlin` (7 files).
  The source of the other adapters spawns `go`, `cargo`/`rustc`, `java` (only
  for `java.semantic`) and `python` with `libclang` (`extract/go`, `extract/rust`,
  `extract/java/semantic.mjs`, `extract/cpp/extract.py`); the layer composes
  none of those tools.
- `archify finalize architecture examples/checkout-ledger.architecture.json
  out/a.html --json --browser-check --no-update-notice` with
  `ARCHIFY_CHROME` at the store's `chrome-linux64/chrome` and
  `ARCHIFY_CHROME_NO_SANDBOX=1`: `status: pass`, all four gates `pass`,
  1.4 s. The same run from a read-only copy of `archify/` (as in the Nix
  store) also passed, and `doctor` from it was clean: the CLI writes nothing
  into its own tree.
- `mcp/server.mjs` over stdio: `initialize` then `tools/list` returned the
  eight tools named above.
- None of these runs needed the network.

### Where files land

- `layers/archify/{default.nix,flake.nix,AGENTS.md}`
- `agents/archify-demo/{default.nix,flake.nix,flake.lock}`, following
  `agents/diagram-design-demo`
- `docs/recordings/archify-demo.cast`
- `CHANGELOG.md`: an `Unreleased` / `Added` entry for `layers/archify` (skills,
  wrapper package, Chromium store, settings, MCP, AGENTS.md line) and one for
  the `archify-demo` agent, in the same style as the diagram-design entries.
- `docs/architecture/layers.md`: a paragraph beside the `Store paths named only
  in config text` note under `Skills`, describing the archify layer's two skill
  directories from one pin, its wrapper package that keeps the pinned tree and
  the Chromium-only Playwright store in the session root's closure, the
  per-platform `chrome-linux64` / `chrome-linux-arm64` directory, and the
  `ARCHIFY_BIN` default.
- Root `flake.nix`: `bundled-archify-layer` and the `onFreeModel` list in
  `bundled-ponytail-layer`. `modules/agent/flake.nix`: `archifyMat` and the
  `archify-layer` check.
- The skills land at `~/skills/archify` and `~/skills/archify-pr`, which
  OpenCode reads and rig links into `.claude/skills`,
  `.config/opencode/skills` and `.agents/skills`.
- Archify writes its output where the command says (`--out`, `--out-dir`,
  the output path) and defaults to `.archify/<type>-<slug>-<timestamp>/` in
  the working directory; both under `/workspace`, which `layers.node`
  already allows for writes.

### Licence

`tt-a1i/archify`: Apache-2.0 (repo `LICENSE`, `archify/LICENSE`,
`archify-pr/LICENSE`, `license: Apache-2.0` in both skills' frontmatter).
`NOTICE` records the move from MIT; code received under MIT before commit
`82c7e0f` keeps that grant, preserved in `LICENSE-MIT`. The vendored parsers
list their licences in `archify/modules/code-analysis/vendor/LICENSES.txt`;
`modules/code-analysis` itself is MIT. Rig vendors nothing; the tree is
fetched by pin.

## Testing Decisions

Prove what an agent gets: the declarations, the closure, the materialized
files, and that the pinned CLI renders and checks a diagram offline. Do not
assert upstream skill text or the CLI's command list.

- Root `flake.nix`: `bundled-archify-layer` as in Acceptance, including the
  `onFreeModel` list in `bundled-ponytail-layer`.
- `modules/agent/flake.nix`: `archifyMat` with `git` and `node` in
  `layerModules` (as `marketingSkillsMat` supplies `node`), and an
  `archify-layer` check that uses it, then in the Nix build sandbox (no
  network) with a temp `HOME`:
  - asserts the skill files listed in Acceptance;
  - runs `archify doctor` and asserts it ends with `Archify is ready.`;
  - runs `archify finalize architecture
    skills/archify/examples/checkout-ledger.architecture.json $TMP/a.html
    --json --browser-check --no-update-notice` and asserts with `jq` that
    `.status == "pass"` and every value in `.gates` is `"pass"`. If Chrome
    cannot start inside the build sandbox, keep the check without
    `--browser-check` and assert `browser-check` is `not-run`, and say so in
    the MR; the proof run then carries the browser gate;
  - creates a two-commit repo with `git -c user.name=t -c user.email=t@t`
    (no session git identity exists) and asserts `archify-pr pr preflight
    --repo-root . --base main --json` gives `.ok == true` and a
    40-character `.headSha`;
  - asserts `ARCHIFY_CHROME`'s default points at `chrome-linux64/chrome` on
    `x86_64-linux` or `chrome-linux-arm64/chrome` on `aarch64-linux`.
  That this passes with no network is the proof that the pinned CLI needs
  nothing fetched at run time.
- The proof run is the end-to-end test with a model. Run it with the
  sandbox's egress log on; it should show no denied host from `archify`. If
  it does, find why before adding the host, and never add Archify's own
  sites to make the update check work. No flake check calls OpenRouter.

## Out of Scope

- `pr attach` without `--dry-run` (writes diagrams to a GitHub PR or GitLab
  MR through `gh` or `glab`) and the hosted story or diagram publishing. They
  need forge credentials (`layers/forge`) and an explicit publish decision.
  An agent that composes `forge` and `archify` can run them later; this spec
  does not promise it.
- `--pr <URL>` on `code-analysis` and `archify start`, and
  `code-analysis import-review <github-pr-url>`: they read the PR through
  `gh`. Use `--base`/`--head` SHAs.
- `story video` (MP4/WebM): untested here; it records through the browser
  and was not run.
- `archify preview` and `code-analysis serve`: live servers for a human with
  a browser.
- Go, Rust, C/C++ and Java `java.semantic` code analysis: their adapters spawn
  `go`, `cargo`/`rustc`, Python with `libclang` and `java`, and the layer
  composes none of those toolchains. A later layer can add them; the AGENTS.md
  line and the docs say which languages work as shipped.
- The repo's development skills under `.agents/skills/`:
  `archify-review` and `archify-tuning` are for working on Archify itself;
  `test-value` and `simplify-codebase` are general but marked
  `internal: true`, and `simplify-codebase` overlaps agency's `janitor` and
  `refactoring` skills. `test-value` could be a separate pick later.
- Upstream's Claude Code marketplace and plugin manifests, `server.json`, the
  `viewer/` and `website/` trees, and the `archify-action` CI guard.
- Adding `archify` to any shipped agent.

## Further Notes

Scan on 2026-12-31: 612 repos searched, 136 skipped (forks, archived, awesome
lists, non-permissive or missing licences, already pinned by rig or agency, or
proposed by an earlier run), 15 candidates, ranked by star velocity since the
last snapshot. Rejected candidates:

- `emilkowalski/skills` (MIT, Markdown): third run as runner-up. Its web
  skills (`emil-design-eng`, `improve-animations`, `fix-layout-shift`,
  `break-ui`, `choreograph`) are good, but they overlap `pbakaus/impeccable`
  in agency's `fetched-skills` (animate, polish, harden), and
  `fix-layout-shift` installs `playwright-core` from npm at run time.
- `Leonxlnx/taste-skill` (MIT): frontend art direction; overlaps
  `impeccable`, as the 2026-12-27 and 2026-12-30 runs found.
- `blader/humanizer`: overlaps `unslop`.
- `LeoBernazzoli/co-op`: needs a relay server the team runs and shared state
  between several developers' agents; slopkit has no such relay.
- `citrolabs/ego-lite`: shares a person's logged-in desktop browser with the
  agent; a headless session has none, and `agent-browser` already covers
  automation.
- `paperclipai/paperclip`: an app for managing agents; its skills are for
  developing it.
- `heygen-com/hyperframes`, `doorlessai/explainer-video`,
  `doorlessai/stickman-video-director`, `fournarin/claymation`,
  `JuneYaooo/rea-video`: video and animation production; overlap `cinetic`,
  or are not work slopkit's agents do.
- `DeadInternetStudios/wet-pixels`: pixel art and Godot lighting for game
  assets; not work slopkit's agents do.
- `career-ops-hq/career-ops`: job search for a person, not agent work.
- `xraymemory/shrooms.md`: a joke prompt ("dose your agent"), no tooling.

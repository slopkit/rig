# Trending port: cinetic and marketing-skills layers

Status: ready (kit::spec). Scope: add two opt-in layers that port skills
trending on GitHub this week. `layers/cinetic` pins the two cinetic skills from
`Leonxlnx/cinetic` (MIT), together with the Node packages, ffmpeg, headless
browser and Python libraries its scripts call, so an agent can build a product
launch film as a Remotion project, check every frame and render an MP4 with no
GUI. `layers/marketing-skills` pins eight skills from
`coreyhaines31/marketingskills` (MIT) for product positioning, page copy and
search audits, so an agent working on a product website writes and reviews its
copy, structure and structured data against a fixed method. Each layer gets a
demo agent on a free OpenRouter model and a recorded proof run.

## Problem Statement

**cinetic.** Slopkit ships many products and each launch wants a short film.
No rig or agency layer can make one. The `chromium` and `agent-browser` layers
drive pages and take screenshots, but nothing turns a product's interface into a
timed, encoded video, and nothing checks motion. A headless agent cannot watch
a video, so it cannot tell a one-frame pop, a dead stop or clipped text from a
good cut. cinetic ships a Remotion kit (`kit/`: a starter project, a motion
library, logo and sound catalogues) and `kit/scripts/frames.mjs`, which renders
contact sheets and full-size stills the agent can read as images. Its `motion`
and `check` commands measure every frame of a render for pops, stepping,
stillness, pace and crowding, then print what to fix. The skill tells the agent
to run those checks after every section, so a headless agent can find and fix
defects without seeing the video play.

**marketing-skills.** Agents that work on slopkit's product websites write
headlines, feature copy and meta tags without a method. The pinned skills cover
prose quality (`unslop`) and frontend design (`impeccable`). Agency's `writing`
layer covers specs and MR descriptions. Nothing covers page copy by page type,
a technical SEO audit (crawlability, canonicals, titles, Core Web Vitals),
structured data (`schema.org` JSON-LD), site structure, how AI answer engines
cite a page, or a launch plan. The marketingskills set also defines one shared
context file (`.agents/product-marketing.md`: product, audience, positioning,
voice). Its other skills read that file before they ask a question. An
unattended agent can write it once from a repo's README and docs, then use it
for every later copy task.

## Solution

### `layers/cinetic`

- **Skills.** Pin two skill directories from `Leonxlnx/cinetic` at one rev (see
  Implementation Decisions):
  - `cinetic`: 233-line `SKILL.md`, `references/`, and the Remotion kit under
    `kit/` (`package.json`, `package-lock.json`, `src/`, `starter/`,
    `scripts/*.mjs`, catalogue JSON). 4.6 MB.
  - `cinetic-studio`: 78-line `SKILL.md`, `references/`, `assets/`, and 12
    Python helpers under `scripts/`. 672 KB.
- **Compose.** `layers.node`: `pkgs.nodejs` (24.22.3, the kit needs Node 22+),
  `npm` and `npx` (the skill type-checks with `npx tsc --noEmit`), and the npm
  registry egress the kit's install step uses when it is not offline.
- **Kit dependencies, built in Nix.** The starter project needs 19 runtime and 3
  dev npm packages (Remotion 4.0.545, React 19, three.js). `kit/package-lock.json`
  (lockfile v3) resolves 327 packages, and the Linux build uses
  `@remotion/compositor-linux-x64-gnu` (a prebuilt binary) and
  `@esbuild/linux-x64`. Rig sessions are a `buildEnv` tree, not an FHS root, so a
  prebuilt binary fetched by `npm install` at run time has no dynamic loader.
  Build the tree once in Nix instead:
  - `pkgs.buildNpmPackage` over `${src}/skills/cinetic/kit` with
    `npmDepsHash` below, `dontNpmBuild = true`, and `autoPatchelfHook` (with
    `stdenv.cc.cc.lib` in `buildInputs`) so the compositor and esbuild binaries
    run. `layers/flue` (buildNpmPackage) and `nix/t3code.nix`
    (autoPatchelfHook on prebuilt npm addons) are the patterns to follow.
  - Export the built `node_modules` as `CINETIC_NODE_MODULES`. `files."AGENTS.md"`
    tells the agent to create films with
    `node ~/skills/cinetic/kit/scripts/new-film.mjs <folder> --name "<Product>" --no-install`
    and then `ln -s "$CINETIC_NODE_MODULES" <folder>/node_modules`. `--no-install`
    is an upstream flag for this case ("when a node_modules folder" is shared),
    and the skill's step 8 already tells the agent how to type-check against
    another folder's `node_modules`.
- **Browser.** Remotion launches a Chrome headless shell. `frames.mjs` reads
  `CINETIC_BROWSER` and passes it as `--browser-executable`. Set it to the
  headless shell from
  `pkgs.playwright-driver.browsers.override { withChromium = false; withFirefox = false; withWebkit = false; withFfmpeg = false; }`:
  `chromium_headless_shell-1255/chrome-headless-shell-linux64/chrome-headless-shell`
  inside that store path (built and checked on rig's nixpkgs lock). Do not
  compose `layers.chromium`: it has `publish = false` (an hour-long source
  build), and Remotion would otherwise try to download its own shell.
- **Packages.**
  - `pkgs.ffmpeg` (9.0.2): `frames.mjs` calls `ffmpeg` and `ffprobe` for
    previews, strips, loudness and motion checks.
  - `pkgs.python3.withPackages (ps: [ ps.numpy ps.opencv4 ])` for the
    `cinetic-studio` scripts. `fx.py`, `fx_preview.py` and `study.py` import
    `cv2`; ten scripts import `numpy`. Only `lettering.py` imports `uharfbuzz`,
    and it also needs `skia` (see Out of Scope), so `uharfbuzz` does not ship.
    Do not compose `layers.python`: its plain `python3` cannot import these.
- **Env defaults.** Declare `CINETIC_BROWSER` and `CINETIC_NODE_MODULES` the
  way `layers/hunt` declares `HUNT_SDK`: a non-required `secrets` entry with a
  `default`.
- **Egress.** `sandbox.network.allow`, for the sound, music and footage the
  skill fetches (step 10, `kit/scripts/sfx.mjs`, catalogue JSON):
  `assets.mixkit.co`, `mixkit.co`, `cdn.coverr.co`, `coverr.co`,
  `isorepublic.com`, `burst.shopifycdn.com`, `opengameart.org`, `kenney.nl`,
  `incompetech.com`, `api.svgl.app`, `svgl.app`, `cdn.jsdelivr.net`. Logos come
  from `simple-icons`, which is already in the built `node_modules`.
- **Files.** `files."AGENTS.md"` (mergeable), one line: make films with the
  `cinetic` skill, create projects with `--no-install` and link
  `$CINETIC_NODE_MODULES`, and run `frames.mjs check` before handing over a
  render.
- **Agents, commands, hooks, MCP, secrets.** None upstream. The repo carries no
  subagent definitions, slash commands, hooks or MCP config.
  `skills/cinetic-studio/agents/openai.yaml` is Codex display metadata (a name
  and a default prompt), not an agent, so it does not ship.

### `layers/marketing-skills`

- **Skills.** Pin eight directories from `coreyhaines31/marketingskills` at one
  rev, all under `skills/`:
  - `product-marketing`: writes and updates `.agents/product-marketing.md`.
    The other skills read that file first.
  - `copywriting`, `copy-editing`: page copy by page type, and a review pass
    over existing copy.
  - `seo-audit`, `ai-seo`, `schema`, `site-architecture`: technical and on-page
    SEO, citation by AI answer engines, JSON-LD structured data, page hierarchy
    and internal links.
  - `launch`: a launch plan by channel and phase.

  The eight are 704 KB together. Each has `SKILL.md`, `references/` (loaded on
  demand) and `evals/evals.json`. They cross-reference each other. The
  references that point outside the set (`programmatic-seo`, `emails`, `offers`,
  `marketing-ideas`, `ads`) are "see also" lines, not steps.
- **Compose.** `layers.node`: `ai-seo` runs
  `node <skill-dir>/scripts/check-ai-crawlers.mjs <url> --probe`. The script has
  no npm dependencies and needs Node 18+.
- **Packages, hooks, MCP, secrets.** None. The repo's `tools/clis/*.js` (one
  per vendor: ActiveCampaign, Ahrefs, Amplitude and others) and
  `tools/integrations/*.md` need accounts slopkit does not have, and they are
  outside the pinned directories.
- **Egress.** None added. An audit of a live page needs that site's domain. The
  agent that composes this layer for real work declares it, as it does for any
  other target.
- **Files.** `files."AGENTS.md"` (mergeable), one line: for product copy and
  page audits, read or create `.agents/product-marketing.md` with
  `product-marketing` first, and treat vendor and partner tables in the skill
  references as optional, never as a reason to sign up for a service.

### OpenRouter model

Both demo agents use `openrouter/z-ai/glm-5.3:free`. The `trending-2026-12-23`
spec adds it to `layers/openrouter` (name "GLM 5.3 (OpenRouter, free)"). If no
task has landed that line yet, add it in whichever of these tasks merges first.
On 2026-12-24 `https://openrouter.ai/api/v1/models` still listed it with prompt
and completion price `0`, `tools` in `supported_parameters`, and a
1,048,576-token context.

## Delivery shape

- **Size:** small to medium. Two layers and two demo agents. The cinetic layer
  carries a `buildNpmPackage` with binary patching and the longer proof run.
  marketing-skills is Markdown plus one Node script. No engine change.
- **Shape:** one `kit::task` per layer. They share only the OpenRouter model
  line.
- **Rationale:** if the Remotion build or render fails, that should not hold
  back marketing-skills, which needs nothing but the pins.

## Acceptance

- Each of `layers/cinetic` and `layers/marketing-skills` has `default.nix`,
  `flake.nix` (thin `layer = import ./default.nix`, like
  `layers/worktrunk/flake.nix`) and a one-line mergeable `AGENTS.md`.
- Root `flake.nix` `bundledChecks` gains:
  - `bundled-cinetic-layer`: compose is exactly `node`; packages non-empty;
    two skills, names `cinetic` and `cinetic-studio`, each with
    `repo = "Leonxlnx/cinetic"`, the `rev` below and `skill` equal to its
    name; `secrets.CINETIC_BROWSER.default` and
    `secrets.CINETIC_NODE_MODULES.default` set.
  - `bundled-marketing-skills-layer`: compose is exactly `node`; eight skills
    with the names listed above, each with
    `repo = "coreyhaines31/marketingskills"`, the `rev` below and `skill`
    equal to its name.
  - `bun run test:nix` (`nix flake check`) passes.
- A materialized agent composing `cinetic` has `skills/cinetic/SKILL.md`,
  `skills/cinetic/kit/scripts/frames.mjs` and `skills/cinetic-studio/SKILL.md`.
  In its environment `ffmpeg -version`, `ffprobe -version` and
  `python3 -c 'import numpy, cv2'` exit 0, and
  `"$CINETIC_BROWSER" --version` prints a version.
- A materialized agent composing `marketing-skills` has `SKILL.md` for all
  eight skills and `skills/ai-seo/scripts/check-ai-crawlers.mjs`.
- Demo agents `agents/cinetic-demo` and `agents/marketing-skills-demo` each
  compose their layer with `opencode` and `openrouter`, and set the model to
  `openrouter/z-ai/glm-5.3:free`.
- **Proof video**, one per demo agent. Record with `asciinema rec`, commit the
  cast to `docs/recordings/<name>-demo.cast`, render it with `agg` to a GIF and
  attach the GIF to the MR. `OPENROUTER_API_KEY` comes from secretspec; if the
  session has no key, ask a human on the MR (`mr_ask_human`) instead of skipping
  the proof. The recording must show the skill loading and its output, not only
  a build:
  - `rig run cinetic-demo "Use the cinetic skill to make an 8-second 1280x720
    film for a CLI called wt that creates git worktrees: show a terminal typing
    'wt switch -c feature', then a list of three worktrees. No sound. Create the
    project with --no-install and link CINETIC_NODE_MODULES, render the preview,
    run frames.mjs motion and check on it, fix what check reports once, and
    print the path of the final MP4."` The cast shows the skill loading, the
    `frames.mjs check` report, and an `.mp4` path. Attach the rendered MP4 (or a
    GIF of it) to the MR next to the cast GIF.
  - `rig run marketing-skills-demo "Create /workspace/site/index.html: a landing
    page for an open-source CLI called wt that manages git worktrees, with a
    title, a hero, three features and an install command. Use the
    product-marketing skill to write .agents/product-marketing.md from it. Then
    run the seo-audit skill on the page and the copywriting skill on its hero,
    add a schema.org SoftwareApplication JSON-LD block with the schema skill,
    and print the findings and the new hero."` The cast shows the skills
    loading, the context file, the audit findings, the rewritten hero and the
    JSON-LD block.
- No shipped agent other than the two demos composes `cinetic` or
  `marketing-skills`.

## Implementation Decisions

### Pins

Rev from `git ls-remote` on each repo's `HEAD`. Hash from
`pkgs.fetchFromGitHub` over the full tree at that rev, built on rig's nixpkgs
lock. The same hash covers every skill directory in the repo.

| layer | repo | rev | hash | skill |
|---|---|---|---|---|
| cinetic | `Leonxlnx/cinetic` | `3f7836b6b7b49f09c4b9768d8930b1ca8004164b` | `sha256-8YRezmRnMIRmhhqzokg+MoQcQE1h/MLXStcUOBydXhI=` | `cinetic`, `cinetic-studio` |
| marketing-skills | `coreyhaines31/marketingskills` | `52e78c716af775e50b80f72025413872aa0b09b5` | `sha256-BRvCSVklxa6rcq8IwlAZpbAPdPUCBP292KlNfepitaU=` | `product-marketing`, `copywriting`, `copy-editing`, `seo-audit`, `ai-seo`, `schema`, `site-architecture`, `launch` |

All ten skill directories sit under `skills/` upstream, so `skill` is the bare
name and `modules/agent/skill-src.nix` finds `skills/<skill>` first.

Kit npm deps: `npmDepsHash = "sha256-0yyzf/XW5FvxP2bQHEdp3RsQ0hJk42xW12+mJEwU2fs="`,
from `prefetch-npm-deps` (rig's nixpkgs) on
`skills/cinetic/kit/package-lock.json` at the rev above. Bump `rev`, `hash` and
`npmDepsHash` together.

### nixpkgs (rig's lock, `23bf3288d87fd6d46b0f2ef6e7050b770839f5d6`)

| attribute | version checked |
|---|---|
| `nodejs` (via `layers.node`) | 24.22.3 |
| `ffmpeg` | 9.0.2 |
| `python3` | 3.14.10 |
| `python3Packages.numpy` | 2.5.4 |
| `python3Packages.opencv4` | 4.13.0 |
| `playwright-driver.browsers` (headless shell only) | builds; contains `chromium_headless_shell-1255` |
| `autoPatchelfHook` | present |
| `opencode` | 2.5.1 |
| `asciinema` | 3.2.1 |
| `agg` | 2.5 |

`skia-python` is not in nixpkgs (only `python3Packages.skia-pathops` 0.9.2,
which is a different library). See Out of Scope.

### Where files land

- `layers/cinetic/{default.nix,flake.nix,AGENTS.md}`
- `layers/marketing-skills/{default.nix,flake.nix,AGENTS.md}`
- `agents/cinetic-demo/default.nix`, `agents/marketing-skills-demo/default.nix`
- `docs/recordings/cinetic-demo.cast`, `docs/recordings/marketing-skills-demo.cast`
- Skills land at `~/skills/<name>`, which OpenCode reads and rig links into
  `.claude/skills`, `.config/opencode/skills` and `.agents/skills`. Neither
  layer ships `.claude/commands/` or `.opencode/command/` files: upstream has
  none, and Claude Code already exposes each skill as `/<skill-name>`.

### Licence

- `Leonxlnx/cinetic`: MIT (repo `LICENSE`; each skill directory has its own
  `LICENSE.txt`, also MIT, and `license: MIT` in its front matter). The sound,
  music and footage the skill fetches at run time carry their sources' licences
  (Mixkit, Coverr, Kenney, CC entries in the catalogues). The skill records
  sources and rights in each film project. Rig vendors none of it.
- `coreyhaines31/marketingskills`: MIT (repo `LICENSE`; no per-skill licence
  files).

## Testing Decisions

Prove what an agent gets: the composed declarations, the materialized files,
and that the scripts run offline. Do not assert upstream skill text.

- Root `flake.nix`: the two `bundled-*-layer` checks in Acceptance.
- `modules/agent/flake.nix` `checks`, a `cinetic-layer` check that materializes
  base + `cinetic` and, with no network:
  - runs `new-film.mjs <tmp> --name Test --no-install`, links
    `$CINETIC_NODE_MODULES`, and runs `node <tmp>/node_modules/typescript/bin/tsc --noEmit -p <tmp>`
    (exit 0);
  - runs `node scripts/frames.mjs still --frame 0` in the project with
    `CINETIC_BROWSER` set, and asserts a non-empty image. This proves the
    patched compositor, the headless shell and the read-only `node_modules` link
    work together. If Remotion's bundler writes into `node_modules` (a webpack
    cache) and fails on the read-only store path, copy the tree
    (`cp -rL "$CINETIC_NODE_MODULES" <folder>/node_modules`) in the
    `AGENTS.md` line and this check instead of linking it.
  - runs `python3 skills/cinetic-studio/scripts/fx_preview.py --help` (exit 0;
    it uses argparse and imports `cv2` and `numpy`).
- Same file, a `marketing-skills-layer` check: the eight `SKILL.md` files exist,
  and `node skills/ai-seo/scripts/check-ai-crawlers.mjs --help` (or, if it has no
  help flag, a run against a local `robots.txt` fixture) exits 0.
- The proof videos are the end-to-end test with a model; no flake check calls
  OpenRouter or a media site.

## Out of Scope

- `cinetic-studio/scripts/lettering.py` and `kinetic.py`: they import
  `skia` (skia-python), which nixpkgs does not package (`lettering.py` also
  imports `uharfbuzz`, which nixpkgs has at 0.56.2). The skill does not
  require them for a film: the Remotion kit renders type itself. Packaging
  skia-python is a separate task if a run shows the agent needs them.
- The 45 other marketingskills skills. Most need an ad, CRM, email or analytics
  account (`ads`, `cold-email`, `revops`, `attribution`, `sms`), or are sales
  work outside the agents slopkit runs (`prospecting`, `sales-enablement`,
  `influencer-marketing`). Add more later by appending pins at the same rev.
- marketingskills `tools/clis/*.js` and `tools/integrations/*.md`: vendor API
  wrappers and partner guides that need paid accounts.
- Both repos' `.claude-plugin/` manifests: rig installs skills by pin, not
  through the Claude plugin marketplace.
- Sound in the cinetic demo. The egress is allowed for real work; the demo turns
  sound off to keep the proof short and independent of third-party sites.
- Adding either layer to any shipped agent.

## Further Notes

Scan on 2026-12-24: 306 repos searched, 69 skipped (forks, archived, awesome
lists, non-permissive or missing licences, already pinned by rig or agency, or
proposed on 2026-12-23), 8 candidates. The run's `gh` token was invalid
(HTTP 401), so the scan ran unauthenticated. It hit GitHub's 60-request limit
(HTTP 429) while listing repo trees, and returned 8 candidates instead of 15.
Candidates were read from shallow clones. Scores are star velocity over one
day against the 2026-12-23 snapshot.

Rejected candidates:

- `doorlessai/explainer-video`: Three.js explainer videos. It overlaps cinetic,
  and its pitch is recreating the look of named YouTube channels.
- `tt-a1i/archify`: interactive diagrams and code maps; overlaps
  `layers/diagram-design` (spec merged in !182) and needs its own pnpm workspace.
- `shanraisshan/claude-code-best-practice`: example configs (weather and time
  demo agents), not reusable skills.
- `mvanhorn/last30days-skill`: social search across Reddit, X, TikTok and
  others; needs accounts and API keys slopkit does not have.
- `paperclipai/paperclip`: an agent-management app; its skills are for
  developing paperclip itself.
- `career-ops-hq/career-ops`: job search; outside the agents slopkit runs.

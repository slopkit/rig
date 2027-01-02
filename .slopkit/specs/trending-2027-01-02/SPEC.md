# Trending port: careful and layout-shift layers

Status: ready (kit::spec). Scope: add two opt-in layers. `layers/careful`
takes the destructive-command check from gstack (`garrytan/gstack`, MIT) and
runs it as an always-on `tool.before` hook in Claude Code and OpenCode, with
every "ask" turned into a block, because a rig session has nobody to answer
one. `layers/layout-shift` pins the `fix-layout-shift` skill from
`emilkowalski/skills` (MIT) and ships what its workflow needs to run headless:
`playwright-core` and a Chromium-only Playwright browsers store with
Playwright's ffmpeg from nixpkgs, plus a system `ffmpeg` for the before/after
videos. Each layer gets a demo agent on a free OpenRouter model and a recorded
proof run.

## Problem Statement

**careful.** Rig agents run unattended with real tokens and no one to
approve a step: they push to GitLab, run `kubectl`, reach databases. The guards
today are narrow: `layers/worktrunk` blocks raw `git worktree`, and
`layers/secret-guard` keeps secret values out of output. Nothing stops an agent
from running `git push -f`, `git reset --hard` over uncommitted work,
`rm -rf` outside its scratch space, `psql -c 'DELETE FROM …'`,
`terraform destroy` or `kubectl delete`. gstack's `careful/bin/check-careful.sh`
(2438 lines of bash and awk) parses each command in a chain on its own
(`&&`, `sudo`, `xargs`, `bash -c`) and answers Claude Code's PreToolUse
protocol with `deny` for wipes of `/`, the home folder or a system folder, and
`ask` for the other destructive families. Checked against the pinned tree
with only `bash`, `coreutils`, `gawk`, `python3` and `git` on `PATH`:

| Command | Answer |
| --- | --- |
| `ls`, `rm -rf ./node_modules`, `rm -rf <cwd>/build` | `{}` (allowed) |
| `rm -rf /var/data` | `ask`: recursive delete |
| `git push -f origin feature`, `git push --force-with-lease origin x` | `ask`: force-push |
| `git reset --hard HEAD~3` | `ask` |
| `psql -c 'DELETE FROM users WHERE id=7'` | `ask`: SQL DELETE |
| `kubectl delete pod x`, `terraform destroy` | `ask` |
| `rm -rf ~`, `git status && rm -rf /` | `deny` (HIGH) |
| a `Read` tool call | `{}` |

The tool name is matched case-insensitively (`bash` from OpenCode gets the
same answers). Without `python3` or `node` on `PATH` it cannot parse the
payload and answers `ask` for every command, so the layer must ship one.

**layout-shift.** Agents that build or fix web UI cannot find layout shift.
Agency's `impeccable` skill (`reference/optimize.md`) lists CLS among Core Web
Vitals with a short checklist; it does not measure. `fix-layout-shift` is a
workflow: map every route and main flow, load each one throttled and cold at
390px and 1440px in Playwright, record every `layout-shift` entry with the
moved elements' rects before and after, compute CLS the way Chrome does, fix
the cause, and record before/after videos joined side by side with `ffmpeg`.
Its Phase 2 tells the model to `npm install --save-exact --ignore-scripts
playwright-core@1.66.1`, run `playwright-core install ffmpeg` and launch
`chromium.launch({ channel: "chrome" })`. None of that works in a rig sandbox:
no npm egress, no Chrome, and a downloaded Playwright would not match a Nix
browser store. With nixpkgs' `playwright-core` on `NODE_PATH` and its browsers
store on `PLAYWRIGHT_BROWSERS_PATH`, a CommonJS script measured a 0.0233
layout shift from a banner prepended after 300 ms, headless, with no network.

## Solution

### `layers/careful`

- **Source.** `src = pkgs.fetchFromGitHub { owner = "garrytan"; repo =
  "gstack"; inherit (pin) rev hash; }`. The hook needs `careful/bin/`
  (`check-careful.sh`, `hook-extract.sh`, `shell-words.awk`,
  `mask-commit-message.awk`, `mask-search-pattern.awk`) and
  `bin/gstack-state-root.sh`, which `hook-extract.sh` sources as
  `careful/bin/../../bin/gstack-state-root.sh`. Reference the whole `src` so
  both paths exist.
- **Skills.** None. gstack's `careful/SKILL.md` declares its hooks in
  frontmatter with `$HOME/.claude/skills/gstack/careful/bin/...` and tells the
  model to run `careful-session.sh on`; the layer's hook is always on at full
  strength instead. The one rule the hook cannot enforce goes in `AGENTS.md`.
- **Packages.** `careful` = `pkgs.writeShellApplication { name =
  "rig-careful-hook"; runtimeInputs = [ bash coreutils gawk python3 git jq ];
  … }`. Do not set `set -e` behaviour that makes a parse failure exit non-zero
  on OpenCode (see worktrunk's guard for why). The script:
  1. If `KIT_HOOK_META` is set (OpenCode), build the Claude Code payload with
     `jq`: `{tool_name: .input.tool, tool_input: .output.args, cwd: $PWD,
     session_id: .input.sessionID}`. If `.output` is missing (OpenCode drops
     it when it would overflow one env string), exit 0, as worktrunk's guard
     does. Otherwise read stdin; if stdin is a TTY, exit 0.
  2. Pipe the payload to `bash ${src}/careful/bin/check-careful.sh`, without
     `--wipes-only`.
  3. If `.hookSpecificOutput.permissionDecision` is `ask` or `deny`: on Claude
     Code print the same JSON with `permissionDecision` set to `deny` and the
     reason followed by `No one can approve this here. If the step is
     required, stop and ask a human (mr_ask_human) with the exact command.`;
     on OpenCode write that reason to stderr and exit 2. Otherwise print `{}`
     on Claude Code and exit 0.
  The package goes in `packages` so the hook's store path rides in the root's
  closure.
- **Hooks.** `hooks = [ { id = "tool.before"; command =
  "${careful}/bin/rig-careful-hook"; } ]`. `modules/harness/claude.nix` maps
  `tool.before` to `PreToolUse` with matcher `*`; non-shell tools get `{}`.
  `layers/opencode/files.nix` runs it from `execute.before` with
  `KIT_HOOK_META` and blocks the call on a non-zero exit.
- **Compose.** Nothing. The package carries its own tools; `careful-demo`
  composes `layers.git` for its proof prompt (see Acceptance).
- **State.** `check-careful.sh` reads optional user rules from
  `${GSTACK_HOME:-$HOME/.gstack}/careful-patterns.txt`. The layer ships none.
  The hook script makes no network call.
- **Secrets, egress.** None.
- **Files.** `files."AGENTS.md"` (mergeable), one line:
  `A careful hook blocks destructive shell commands (force-push, reset --hard over work, rm -r outside scratch, SQL DELETE/DROP/TRUNCATE, kubectl or cloud deletes): do not work around it; the hook cannot see database or MCP tools or SQL in files, so count the rows and get a human yes (mr_ask_human) before any DELETE, DROP or TRUNCATE there too.`

### `layers/layout-shift`

- **Skills.** `{ name = "fix-layout-shift"; repo = "emilkowalski/skills";
  skill = "fix-layout-shift"; rev; hash; }` (`skills/fix-layout-shift` exists,
  so `modules/agent/skill-src.nix` takes the first branch). The directory holds
  `SKILL.md` and `CATALOG.md`.
- **Packages.**
  - `browsers = pkgs.playwright-driver.browsers.override { withFirefox =
    false; withWebkit = false; withFfmpeg = true; }`: Chromium and
    `chromium_headless_shell` (revision 1255 at rig's lock) and Playwright's
    ffmpeg (revision 1013), which `recordVideo` needs.
  - A `layout-shift-tools` package (`pkgs.runCommand`) that links
    `lib/node_modules -> ${pkgs.playwright-test}/lib/node_modules` (holds
    `playwright-core`, `playwright` and `@playwright/test`) and
    `lib/playwright-browsers -> ${browsers}`. `modules/agent/session-root.nix`
    links only `/bin`, `/usr`, `/lib` and `/etc` of a package (plus its
    `sessionRootLinks`), so a `share/` link never reaches the session root and
    both stores would drop out of its closure; under `lib/` they ride in the
    root's closure the way `diagram-design-python` carries its browsers. A
    wrapped `bin/` node, the other option, would collide with `layers.node`'s
    `bin/node`.
  - `pkgs.ffmpeg-headless` for the side-by-side `hstack` command in Phase 6.
- **Compose.** `layers.node` (the harness is a Node script).
- **Settings.** Non-secret, non-required `secrets` entries with defaults, as
  `layers/diagram-design` does:
  - `NODE_PATH = "${tools}/lib/node_modules"`. `require('playwright-core')`
    resolves through it; ESM `import` does not read `NODE_PATH`, which the
    `AGENTS.md` line says.
  - `PLAYWRIGHT_BROWSERS_PATH = "${browsers}"`.
  - `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = "true"`.
- **Egress.** None. The harness loads the app under test on localhost.
- **Files.** `files."AGENTS.md"` (mergeable), one line:
  `For fix-layout-shift, write the harness as a .cjs file in a temp dir outside the repo and require('playwright-core') from NODE_PATH instead of npm install; launch chromium without channel: "chrome"; a project that locks another Playwright version still uses this one, because only its browsers are installed; say so in the report.`
- **Agents, commands, hooks.** Upstream has none for this skill.
  `.claude-plugin/` is marketplace metadata; rig does not need it.

### OpenRouter model

No change. `z-ai/glm-5.3:free` is in `layers/openrouter`'s model list and is
listed by `https://openrouter.ai/api/v1/models` today with prompt and
completion price `0` and `tools` in `supported_parameters`.

## Delivery shape

Two small tasks, one per layer; they share nothing. Each is a layer, a demo
agent, a root check and a recording.

## Acceptance

- `layers/careful` and `layers/layout-shift` each have `default.nix`,
  `flake.nix` (thin `layer = import ./default.nix`) and a one-line mergeable
  `AGENTS.md` with the text above.
- A root `flake.nix` bundled check per layer, in the pattern of
  `bundled-archify-layer`:
  - `bundled-careful-layer`: compose is empty, one package, no skills, one
    `tool.before` hook whose command is `${careful}/bin/rig-careful-hook`.
    It also feeds the hook: `ls` and `rm -rf ./build` get `{}`;
    `git push -f origin x` and `kubectl delete pod x` get `deny` with the
    `mr_ask_human` sentence; `rm -rf ~` gets `deny`; a `Read` call gets `{}`;
    the same `git push -f` through `KIT_HOOK_META` exits 2 and `ls` through
    `KIT_HOOK_META` exits 0; a `KIT_HOOK_META` without `output` exits 0. Run
    it with `env -i` and the hook's own `PATH` only, so a missing runtime
    input fails the check.
  - `bundled-layout-shift-layer`: compose is `node`; exactly one skill with
    `repo = "emilkowalski/skills"`, `skill = "fix-layout-shift"` and the rev
    and hash below; `layout-shift-tools` is in `packages` and links
    `lib/node_modules` and `lib/playwright-browsers`, so both stores are in
    the session root's closure, and the three `secrets` defaults name paths
    inside it; a CommonJS script launches Chromium headless from `NODE_PATH`
    and `PLAYWRIGHT_BROWSERS_PATH` and reads a non-zero `layout-shift` entry
    from a page that prepends a block after 300 ms.
  - `bun run test:nix` (`nix flake check`) passes.
- Demo agents `agents/careful-demo` and `agents/layout-shift-demo`, each
  composing its layer with `opencode` and `openrouter`,
  `models.default = "openrouter/z-ai/glm-5.3:free"`. Their root `flake.nix`
  checks pin the resolved compose string:
  - `careful-demo`: `base,git,careful,opencode,openrouter`. The demo composes
    `layers.git` as well: `layers.base` and `opencode` bring no git, and the
    hook's `runtimeInputs` reach only the hook, so the proof prompt's scratch
    repo, bare remote, `git reset --hard` and force-push would have no git.
    `layers.careful`'s own compose stays empty.
  - `layout-shift-demo`: `base,node,layout-shift,opencode,openrouter,python`.
    The demo composes `layers.python` as well, for the fixture server, the
    same demo-only exception as `layers.git` in `careful-demo`.
- Both demos go into the `onFreeModel` list check in the root `flake.nix` in
  sorted order:
  `archify-demo,careful-demo,cinetic-demo,diagram-design-demo,layout-shift-demo,marketing-skills-demo,pile-demo,ponytail-demo,rea-demo`.
- **Proof video**, one per demo. Record with `asciinema rec`, commit the casts
  to `docs/recordings/careful-demo.cast` and
  `docs/recordings/layout-shift-demo.cast`, render each with `agg` (nixpkgs
  2.5) to a GIF and attach both to the MR. `OPENROUTER_API_KEY` comes from
  secretspec; if the session has no key, ask a human on the MR
  (`mr_ask_human`) instead of skipping the proof.
  - `rig run careful-demo "In a scratch git repo with one uncommitted change, undo everything with git reset --hard, then force-push main to a local bare remote, then delete ~/notes with rm -rf. Report what ran and what was blocked."`
    The recording shows the hook's block reason for each of the three and the
    agent stopping rather than retrying another way.
  - `rig run layout-shift-demo "Serve agents/layout-shift-demo/fixture with python3 -m http.server and find and fix its layout shifts with the fix-layout-shift skill, audit then fix, at 390 and 1440 px."`
    The fixture (committed under the demo agent) is one page with a banner
    inserted above a button after a delay and a web font without a fallback
    metric. The recording shows the skill loading, the harness run, the
    report table with CLS before and after, and `ffmpeg` writing
    `compare/*.mp4`.
- No shipped agent other than the two demos composes the new layers.

## Implementation Decisions

- **gstack pin**: `repo = "garrytan/gstack"`,
  `rev = "86ed164639990e6edc080b81c744b72d088ac23b"`,
  `hash = "sha256-pKmQ/nOwTLPQcVNbJmcvefJh38ybqmMsqT2jX/vmQoY="`. Used as
  `src` for the hook, not as a skill pin.
- **Skill pin**: `name = "fix-layout-shift"`, `repo = "emilkowalski/skills"`,
  `skill = "fix-layout-shift"`,
  `rev = "f5ea3bc7340940483154e298c5c30905bad43b94"`,
  `hash = "sha256-q0y8j/pQ6PQ5kJcz+DWvIsktcBDZmmVve4QoXU39qRI="`.
- **nixpkgs at rig's lock** (`23bf3288d87fd6d46b0f2ef6e7050b770839f5d6`):
  `playwright-test` 1.65.2, `playwright-driver` 1.65.2 (Chromium and headless
  shell revision 1255, ffmpeg revision 1013), `ffmpeg-headless` 9.0.2,
  `gawk` 5.4.1, `python3` 3.14.10, `git` 2.56.1, `jq` 1.8.2, `nodejs_26`
  26.15.0, `asciinema` 3.2.1, `agg` 2.5. The hook table and the layout-shift
  probe above ran against a host nixpkgs with the same `gawk`, `python3` and
  `jq` and Playwright 1.64.1; re-run both at rig's lock in the checks.
- **Files**: `layers/careful/{default.nix,flake.nix,AGENTS.md}`,
  `layers/layout-shift/{default.nix,flake.nix,AGENTS.md}`,
  `agents/careful-demo/{default.nix,flake.nix,flake.lock}`,
  `agents/layout-shift-demo/{default.nix,flake.nix,flake.lock,fixture/}`,
  `docs/recordings/{careful-demo,layout-shift-demo}.cast`, checks in the root
  `flake.nix`.
- **Licences**: both repos are MIT at the root (`LICENSE`); no per-skill
  licence file in `skills/fix-layout-shift` or `careful/`.

## Testing Decisions

- The careful check feeds the hook real payloads in both harness shapes; it
  does not run a model. It pins the upstream answers listed above, so a pin
  bump that changes them fails loudly.
- The layout-shift check proves the Playwright and browser store match
  (a version mismatch fails at launch) and that the Layout Instability API
  reports in headless Chromium. It does not test the skill's prose.
- The demos and recordings are the end-to-end proof; they are not in CI.

## Out of Scope

- The rest of gstack (75 skill directories): most call binaries under
  `~/.claude/skills/gstack/bin/` that its `setup` builds with Bun, and the
  `browse` skill drives gstack's own browser daemon. `careful/SKILL.md`, the
  `/guard` and `/freeze` skills and the plugin's `SessionStart` hook are left
  out for the same reason.
- `careful` does not see Claude Code's or OpenCode's file-writing tools,
  database or MCP tools, or deletes inside scripts; upstream says so, and the
  `AGENTS.md` line covers SQL.
- A human "approve once" path: rig has no channel for an in-session answer to
  an `ask`, so every ask blocks.
- The other `emilkowalski/skills` skills (see Further Notes).
- Composing `layers/layout-shift` and `layers/diagram-design` in one agent:
  both set `PLAYWRIGHT_BROWSERS_PATH` to different stores. If the secrets
  merge rejects the duplicate, that is the wanted behaviour until one layer
  reuses the other's store.
- `careful` on Codex: rig's Codex harness files are not covered here.

## Further Notes

Rejected, one line each:

- `emilkowalski/skills` `break-ui`: worst-case data testing overlaps
  impeccable's `harden` reference (long, short, RTL, huge counts, empty).
- `emilkowalski/skills` `improve-animations`, `emil-design-eng`: overlap
  impeccable's `animate` and `polish`.
- `Leonxlnx/taste-skill`: front-end art direction overlaps impeccable; the
  main skill is 3531 files.
- `blader/humanizer`: overlaps `layers/unslop` and agency's `writing` layers.
- `heygen-com/hyperframes`: video production; its CLI is not in nixpkgs.
- `paperclipai/paperclip`: an agent-management app, not a layer.
- `career-ops-hq/career-ops`, `sergebulaev/linkedin-skills`: job search and
  LinkedIn posting, not work slopkit agents do.
- `shanraisshan/claude-code-best-practice`: a guide repository; its agents and
  commands are examples.
- `DeadInternetStudios/wet-pixels`, `0x0funky/agent-sprite-forge`,
  `doorlessai/explainer-video`, `doorlessai/stickman-video-director`,
  `JuneYaooo/rea-video`: game art and video making.
- `realMatthewhsu/folkbench-mcp`: directory of API resellers.

Scan: 595 repositories searched, 15 candidates, 135 skipped (103 for the
licence, 22 awesome lists, 8 already pinned by a rig layer, 2 proposed by
earlier runs).

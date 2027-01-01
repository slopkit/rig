# Trending port: log-distill layer

Status: ready (kit::spec). Scope: add one opt-in layer, `layers/log-distill`,
that ports the `log-distill` skill from `alirezarezvani/claude-skills` (MIT),
which is trending on GitHub this week. The skill is one stdlib Python script
that cuts a failed test, build or CI log down to the failures that explain it:
it strips colour codes, timestamps and progress bars, recognises the runner
(pytest, jest, vitest, go test, cargo test, tsc, eslint, GitHub Actions),
removes repeats of the same failure, groups what is left by cause with a count,
and keeps project frames. The layer pins the skill directory, ships a
`log-distill` command for it, and adds `gitlab-log-distill`, a wrapper that
first strips GitLab's job-trace line prefixes: without that, the script does not
recognise the runner in a GitLab trace (measured below). The layer gets a demo
agent on a free OpenRouter model and a recorded proof run.

## Problem Statement

Slopkit's agents read failed CI jobs all the time: Developer and Tester fix red
pipelines, Steward and reviewers look at why a merge request is blocked. Today
they read the raw job trace (`glab ci trace <id>` or
`GET projects/:id/jobs/:id/trace`) into their context. A trace is mostly runner
setup, Nix store copies and passing tests, and the failure can repeat dozens of
times. Nothing in rig's or agency's `layers/` reduces a log: agency's
`diagnosing-bugs` skill says how to reason about a failure, not how to get it
out of 700 lines.

Measured on 2027-01-01 with the script at the pin below, on real slopkit job
traces, after stripping GitLab's line prefixes (see Solution):

| job | raw trace | kept | what it found |
|---|---|---|---|
| `slopkit/mem` job 100688 (`test`) | 700 lines, ~6,371 tokens | ~229 tokens | runner `cargo`, 1 group: `assertion failed: root.join(".git/MERGE_HEAD").exists()` at `crates/mem-core/tests/remote.rs:347:5` |
| `slopkit/hunt` job 147858 (`test`) | 701 lines, ~13,846 tokens | first three groups | the Nix build failure and, inside it, `failed to parse manifest at /build/source/Cargo.toml … error inheriting license from workspace root` |
| `slopkit/agency` job 144690 (`test-integration-main`) | 202 lines, ~2,342 tokens | ~156 tokens | `Error: merge !1 timed out (state=opened)` with its two project frames |
| `slopkit/hunt` job 123363 (`test`) | 1,173 lines | last 40 lines, exit 3 | no failure markers (the job stopped during a Nix build); the script says so instead of guessing |

Tokens are the script's own estimate (about four characters per token).

GitLab traces need one extra step. Every line of a GitLab job trace starts with
an RFC 3339 timestamp and a stream tag (`2027-01-01T09:09:55.752242Z 01E `, with
`00O+` on section markers). On the raw `slopkit/mem` trace above the script
detected no runner (`"tools": []`) and returned 5 generic groups; with the
prefixes removed it detected `cargo` and returned the one real failure. Upstream
handles GitHub Actions' format, not GitLab's.

## Solution

### `layers/log-distill`

- **Skill.** Pin one directory from `alirezarezvani/claude-skills`:
  `skill = "engineering/log-distill/skills/log-distill"`. There is no
  `skills/engineering/…` in the repo, so `modules/agent/skill-src.nix` takes its
  second branch and copies the path from the repo root. The directory holds 5
  files (120 KB): `SKILL.md`, `scripts/log_distill.py` (544 lines, imports only
  `argparse`, `json`, `os`, `re`, `sys`), `assets/sample_gha_jest.log` and two
  files under `references/`. It lands at `~/skills/log-distill`, and the
  SKILL.md's `python3 scripts/log_distill.py` works from there.
- **Packages.** One package, `log-distill` (`pkgs.runCommand` with
  `makeWrapper`, the pattern of `diagram-design-python`), with `src` the same
  `fetchFromGitHub` as the skill pin:
  - `bin/log-distill`: `pkgs.python3` running
    `${src}/engineering/log-distill/skills/log-distill/scripts/log_distill.py`
    with every argument passed through.
  - `bin/gitlab-log-distill`: a `pkgs.writeShellApplication` script. It takes a
    file or `-` (stdin) as its first argument and passes the rest to
    `log-distill`. It deletes each line's leading
    `^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z [0-9a-f]{2}[OE]\+? ?` with
    `sed -E` and pipes the result to `log-distill -`. It never writes the input
    file.
  The root links this package through `/bin`, which keeps the pinned tree in
  the session root's closure.
- **Compose.** `layers.python` for `python3` on `PATH` (the skill tells the
  model to call `python3` directly). Do not repeat `pkgs.python3` in
  `packages`.
- **Files.** `files."AGENTS.md"` (mergeable), one line:
  `A failed test, build or CI job log longer than a screen goes through the log-distill skill before you read it: gitlab-log-distill <file|-> for a GitLab job trace (glab ci trace <id>, or the jobs/<id>/trace API), log-distill <file|-> for anything else; read the largest group first, grep the full log for anything cut, and treat exit 3 (no failure markers) as "read the tail", never as "passed".`
- **Hooks.** None. Upstream's `hooks/skill_router.py` is a Claude Code
  `UserPromptSubmit` hook that adds a hint naming the skill when a prompt
  matches its patterns; the AGENTS.md line does that job in every harness.
- **Agents and commands.** Upstream has no subagent for this skill. Its slash
  command `commands/cs-log-distill.md` calls
  `${CLAUDE_PLUGIN_ROOT}/skills/log-distill/scripts/log_distill.py`, a plugin
  path rig does not create; see Out of Scope.
- **MCP.** None upstream, none added.
- **Secrets.** None. The script reads a local file or stdin and makes no
  network calls. Fetching a trace uses whatever forge layer the agent already
  composes (`gitlab`, `forge`).
- **Egress.** None added.

### OpenRouter model

No change. `z-ai/glm-5.3:free` is already in `layers/openrouter`'s model list.
On 2027-01-01 `https://openrouter.ai/api/v1/models` still listed it with prompt
and completion price `0` and `tools` in `supported_parameters`.

## Delivery shape

- **Size:** small. One layer, one wrapper package with two commands, one demo
  agent, one bundled check, one materialize check; no runtime behaviour change.
- **Shape:** one `kit::task`.
- **Rationale:** one skill pin and a Python wrapper, the same shape as
  `layers/unslop` plus a package. The work is the GitLab wrapper, its fixture
  and the proof run.

## Acceptance

- `layers/log-distill` has `default.nix`, `flake.nix` (thin
  `layer = import ./default.nix`, like `layers/worktrunk/flake.nix`) and the
  one-line mergeable `AGENTS.md` above.
- Root `flake.nix` `bundledChecks` gains `bundled-log-distill-layer`,
  asserting:
  - compose names are exactly `python`; packages non-empty;
  - exactly one skill:
    `{"hash":"sha256-3Y+mAGjXrgII6ZXT8x3N2bpcAS11Kh0q5rdzOF5xnzQ=","name":"log-distill","repo":"alirezarezvani/claude-skills","rev":"7c0ac67af0f9f4043685519f9913c84b31fc658e","skill":"engineering/log-distill/skills/log-distill"}`;
  - `mcp`, `secrets` and `hooks` are empty;
  - the `log-distill-demo` root's closure contains the pinned source (as
    `bundled-diagram-design-layer` checks with `closureInfo`);
  - the only agent that composes `log-distill` is `log-distill-demo`.
  `bun run test:nix` (`nix flake check`) passes.
- Root `flake.nix` `bundled-ponytail-layer`'s `onFreeModel` list gains
  `log-distill-demo` in sorted position, since the demo also defaults to
  `openrouter/z-ai/glm-5.3:free`; without this its assertion fails. If
  `archify-demo` (spec `trending-2026-12-31`) has landed first, keep it in the
  list.
- `modules/agent/flake.nix` defines `logDistillMat = engine.materializeAgent { … }`
  with `layerModules` holding `base`, `python`, `rust`, `log-distill`,
  `opencode` and `openrouter`, and
  `agentModule = import ../../agents/log-distill-demo/default.nix`, the same
  shape as `marketingSkillsMat`. The materialized demo has
  `skills/log-distill/SKILL.md`, `skills/log-distill/scripts/log_distill.py`
  and `skills/log-distill/assets/sample_gha_jest.log`.
- Demo agent `agents/log-distill-demo` composes `log-distill`, `rust`,
  `opencode` and `openrouter`, and sets
  `models.default = "openrouter/z-ai/glm-5.3:free"`. `rust` is there so the
  model can produce a real `cargo test` failure offline; the layer itself does
  not compose it.
- **Proof video.** Record with `asciinema rec`, commit the cast to
  `docs/recordings/log-distill-demo.cast`, render it with `agg` to a GIF and
  attach the GIF to the MR. `OPENROUTER_API_KEY` comes from secretspec; if the
  session has no key, ask a human on the MR (`mr_ask_human`) instead of
  skipping the proof. Prompt:
  `rig run log-distill-demo "Use the log-distill skill. First run log-distill --sample and tell me which of its two groups to fix first and why. Then in /workspace/rates run cargo new --lib rates, write a convert(amount, currency) function that looks the rate up in a HashMap with only EUR and USD, and add twelve #[test] functions that call it with currencies the map does not have plus one that expects a wrong USD result. Run cargo test 2>&1 | tee test.log, distill test.log, and tell me how many distinct causes there are, which one to fix first, and the file and line. Do not read test.log itself."`
  The cast must show the skill loading, the `--sample` output with its two
  groups, the `cargo test` run failing, the distilled output with the runner
  shown as `cargo` and the missing-currency panics in one group with their
  count, and the model's answer naming the file and line. No raw `test.log`
  dump.
- No shipped agent other than `log-distill-demo` composes `log-distill`.

## Implementation Decisions

### Pin

| layer | repo | rev | hash | skill |
|---|---|---|---|---|
| log-distill | `alirezarezvani/claude-skills` | `7c0ac67af0f9f4043685519f9913c84b31fc658e` (`main`, 2026-12-31, release v2.14.22; skill `metadata.version: 1.0.0`) | `sha256-3Y+mAGjXrgII6ZXT8x3N2bpcAS11Kh0q5rdzOF5xnzQ=` | `engineering/log-distill/skills/log-distill` |

The fetch is the whole repo (about 4,200 files, 52 MB unpacked); only the
5-file skill directory is copied into `~/skills`. Define
`pin = { repo; rev; hash; }` and `src = pkgs.fetchFromGitHub { … }` once, as
`layers/diagram-design/default.nix` does, and use `src` for both the skill and
the package so they cannot drift.

### nixpkgs (rig's lock, `23bf3288d87fd6d46b0f2ef6e7050b770839f5d6`)

| attribute | version checked | notes |
|---|---|---|
| `python3` | 3.14.10 | via `layers.python`, and the wrapper's interpreter |
| `gnused` | (stdenv) | `sed -E` in `gitlab-log-distill` |
| `glab` | 1.138.0 | not composed; `glab ci trace` is how agents with a GitLab layer get a trace |
| `asciinema` | 3.2.1 | proof recording |
| `agg` | 2.5 | cast to GIF |

### What was run on 2027-01-01

With the host's Python 3, from a shallow clone at the pin:

- `log_distill.py --sample`: exit 0, "40 failure(s), 2 distinct, from 1057
  lines (~8877 tokens)", runner `jest, github-actions`.
- The same from a read-only copy of the skill directory (as in the Nix
  store): exit 0, no `__pycache__` written.
- `--output json` returns `source`, `tools`, `input_lines`, `input_tokens`,
  `failures`, `distinct`, `groups`, `summary`, `failing_steps`, `verdict`,
  `cleaned`.
- The four slopkit job traces in the Problem Statement, raw and with the
  prefix `sed` above. Raw `slopkit/mem` 100688: `verdict FAILURES_FOUND`,
  `tools []`, 5 groups. Stripped: `tools ["cargo"]`, 1 group.
- A stdlib `unittest` run with 5 `KeyError` tests and 1 assertion failure:
  runner not recognised, generic fallback, 2 groups each counted `x1`. The
  script does not parse `unittest`; this is why the demo uses `cargo test`.
- `slopkit/rig` job 148233 (`website:version`): the cause is two stderr lines
  without the word "error" ("OLD … names rig 0.5.33, released is 0.5.172");
  the script kept only `ERROR: Job failed: exit status 3`. Recorded in the
  layer's docs as a limit: a script's own plain-text message can be dropped.

None of these runs needed the network.

### Where files land

- `layers/log-distill/{default.nix,flake.nix,AGENTS.md}`
- `layers/log-distill/tests/gitlab-cargo.trace`: a short GitLab-format trace
  written for the check (timestamps, `00O+section_start` markers, `01O`/`01E`
  lines, a `cargo test` run where one assertion fails in three tests). Do not
  copy a real slopkit trace into the repo.
- `agents/log-distill-demo/{default.nix,flake.nix,flake.lock}`, following
  `agents/diagram-design-demo`.
- `docs/recordings/log-distill-demo.cast`
- `CHANGELOG.md`: an `Unreleased` / `Added` entry for `layers/log-distill`
  (skill, `log-distill` and `gitlab-log-distill`, AGENTS.md line) and one for
  the `log-distill-demo` agent, in the style of the diagram-design entries.
- `docs/architecture/layers.md`: a short paragraph under `Skills` on a skill
  pinned by a nested path (`engineering/log-distill/skills/log-distill`) and
  the wrapper that keeps the pinned tree in the root's closure.
- Root `flake.nix`: `bundled-log-distill-layer` and the `onFreeModel` list.
  `modules/agent/flake.nix`: `logDistillMat` and the `log-distill-layer`
  check.
- The skill lands at `~/skills/log-distill`, which OpenCode reads and rig
  links into `.claude/skills`, `.config/opencode/skills` and `.agents/skills`.

### Licence

`alirezarezvani/claude-skills`: MIT (repo `LICENSE`, "Copyright (c) 2025
Alireza Rezvani"; `license: MIT` in the skill's frontmatter and in
`engineering/log-distill/.claude-plugin/plugin.json`). The skill directory has
no licence file of its own. Rig vendors nothing; the tree is fetched by pin.

## Testing Decisions

Prove what an agent gets: the declarations, the closure, the materialized
files, and that the pinned script distills a log offline, including a GitLab
trace. Do not assert upstream skill text or exact token counts.

- Root `flake.nix`: `bundled-log-distill-layer` as in Acceptance, including the
  `onFreeModel` list in `bundled-ponytail-layer`.
- `modules/agent/flake.nix`: `logDistillMat` with `python` and `rust` in
  `layerModules`, and a `log-distill-layer` check that uses it, then in the
  Nix build sandbox (no network):
  - asserts the skill files listed in Acceptance;
  - runs `log-distill --sample --output json` and asserts with `jq` that
    `.verdict == "FAILURES_FOUND"`, `.failures == 40` and `.distinct == 2`;
  - runs `gitlab-log-distill layers/log-distill/tests/gitlab-cargo.trace
    --output json` and asserts `.tools` contains `"cargo"`, `.distinct == 1`,
    and no group's `message` starts with a `[0-9a-f]{2}[OE]` tag;
  - runs `log-distill` on the same fixture without the wrapper and asserts
    `.tools` does not contain `"cargo"`. If upstream later learns GitLab's
    format this assertion fails, and the wrapper can go;
  - pipes the fixture through `gitlab-log-distill -` and asserts the same
    result as the file form;
  - asserts exit 3 on a file of passing output with no failure markers.
- The proof run is the end-to-end test with a model. No flake check calls
  OpenRouter.

## Out of Scope

- Upstream's slash command `commands/cs-log-distill.md`: it needs
  `${CLAUDE_PLUGIN_ROOT}`, which only a Claude Code plugin install sets, and it
  repeats the skill's workflow. The AGENTS.md line and the two commands cover
  it.
- Upstream's `UserPromptSubmit` skill-router hook: Claude Code only, and its
  job (naming the skill) is done by the AGENTS.md line.
- Fetching traces. `gitlab-log-distill` reads a file or stdin; getting the
  trace is the forge layer's job, and this layer adds no GitLab token or
  egress.
- Teaching the script GitLab's format, `unittest`, `bun test` or `nextest`.
  That is an upstream change; the wrapper covers GitLab's prefixes until then.
- The other 515 skills in the repo, including its engineering plugins
  (`test-impact`, `agent-run-forensics`, `commit-craft`, `agents-md-audit`,
  `hook-doctor`); see Further Notes.
- Adding `log-distill` to any shipped agent. Which agency roles compose it is
  a separate change in agency once the layer is published.

## Further Notes

Scan on 2027-01-01: 605 repos searched, 137 skipped (forks, archived, awesome
lists, non-permissive or missing licences, already pinned by rig or agency, or
proposed by an earlier run), 15 candidates, ranked by star velocity since the
last snapshot. `alirezarezvani/claude-skills` was a first sighting (31,823
stars, 90 days old, pushed 2026-12-31). Rejected candidates and other skills
considered:

- `alirezarezvani/claude-skills` `test-impact` (stdlib, picks tests from an
  import graph): reads Python, JS/TS and Go only and knows vitest, jest and
  mocha, not `bun test`; on slopkit's Rust and Bun repos it would answer
  "run all" most of the time.
- `alirezarezvani/claude-skills` `agent-run-forensics` (stdlib, checks claims
  against session transcripts): reads Claude Code and Codex transcripts, not
  OpenCode's, and its hint is a Claude-only hook. Worth a later spec for the
  Debrief work if rig sessions keep Claude Code transcripts.
- `Leonxlnx/taste-skill` (MIT): frontend art direction; overlaps
  `pbakaus/impeccable` in agency's `fetched-skills`, as the 2026-12-27,
  2026-12-30 and 2026-12-31 runs found.
- `emilkowalski/skills` (MIT): overlaps `impeccable`; `fix-layout-shift`
  installs `playwright-core` from npm at run time.
- `blader/humanizer`, `farrashaykar/not-just-x`: overlap `unslop`.
- `heygen-com/hyperframes`, `doorlessai/explainer-video`,
  `doorlessai/stickman-video-director`, `JuneYaooo/rea-video`: video
  production; overlap `cinetic`, or are not work slopkit's agents do.
- `DeadInternetStudios/wet-pixels`: pixel art and Godot lighting for game
  assets; not work slopkit's agents do.
- `paperclipai/paperclip`: an app for managing agents; its skills are for
  developing it.
- `shanraisshan/claude-code-best-practice`: a tutorial repo; its agents are
  examples.
- `career-ops-hq/career-ops`: job search for a person, not agent work.
- `realMatthewhsu/folkbench-mcp`: rankings of Chinese AI API resellers from a
  hosted service; not agent work.
- `xraymemory/shrooms.md`: a joke prompt, no tooling.

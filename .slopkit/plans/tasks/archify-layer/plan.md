---
title: An archify layer explains a branch or MR from its code and ships a proven demo
status: "status::draft"
kind: task
spec: trending-2026-12-31
source_mr_iid: 333
split_from_mr_iid: 333
mr_iid: 336
---
# An archify layer explains a branch or MR from its code and ships a proven demo

**Outcome:** an agent composing `layers/archify` can turn a branch or merge request into an offline pack of diagram views and checked diagrams taken from the code itself, and `agents/archify-demo` records that path end to end on the free OpenRouter model.

**Spec:** [trending-2026-12-31](../../../specs/trending-2026-12-31/SPEC.md), `layers/archify`.

## Problem and evidence

When a rig agent reviews or describes a merge request, it reads the diff file by file and writes prose. Nothing in rig's `layers/` maps a change onto the code structure around it: which modules it touches, what imports them, whether it adds an import cycle or a hub, which checks cover the touched code. A reviewer on a 30-file MR rebuilds that picture in its context every time, and the human reading the review gets none of it.

`layers/diagram-design` (`trending-2026-12-23`) draws a diagram the model describes and checks its geometry; it never reads the repository. Archify's PR path starts from the code: `archify pr preflight` pins base and head SHAs and returns a static receipt with a materiality verdict, `archify code-analysis prepare` parses the repo and runs coupling and complexity rules, `archify pr build --platform gitlab` writes offline `views/*.html`, and `archify finalize --browser-check` validates, renders and checks a diagram in headless Chrome with repairable diagnostics. The 2026-12-30 trending run rejected Archify as overlapping `diagram-design`; that holds for hand-authored diagrams, not for the PR path and code analysis.

## In scope

- An opt-in `layers/archify` pinning both `archify` and `archify-pr` from `tt-a1i/archify` at the spec's single rev and hash, with one fetched tree serving both skills, the wrapper binaries, the MCP server and the tree's `share/archify` copy.
- An `archify` wrapper package: `bin/archify`, `bin/archify-pr` and `bin/archify-mcp` on `nodejs_26`, the four settings as non-required defaults, the pinned tree referred to from the package, and a Chromium-only Playwright store reachable through it, plus `procps` for the CLI's `ps`.
- Composition of `layers.node` and `layers.git` only, and no sandbox grant beyond the egress and writes those two layers already allow.
- Four non-secret, non-required settings defaults: `ARCHIFY_BIN`, `ARCHIFY_CHROME` for the host platform, `ARCHIFY_CHROME_NO_SANDBOX=1` and `ARCHIFY_UPDATE_CHECK_DISABLED=1`.
- A stdio MCP entry named `archify`, running the wrapper's `archify-mcp` with no args and an empty env.
- One mergeable `AGENTS.md` line: use `archify-pr` for branch or MR explanation, pin base and head with `git merge-base`, analyse code only for JS/TS, Python, Java or Kotlin, stop at the local pack, never `pr attach` without `--dry-run` unless asked, and run `archify finalize --browser-check` until it passes.
- `agents/archify-demo` composing `archify`, `opencode` and `openrouter` with `models.default = "openrouter/z-ai/glm-5.3:free"`, and the `bundled-ponytail-layer` `onFreeModel` list updated for it.
- A root bundled composition check and an engine materialize check that builds the layer offline in the Nix sandbox, covering the declarations, the closure, the MCP entry, `doctor`, `pr preflight`, code analysis, `pr build`, `finalize --browser-check` and the host-platform Chrome path.
- A recorded proof run: `docs/recordings/archify-demo.cast` committed and an `agg` GIF attached to the MR, showing the skill load, preflight pinned SHAs, analysed files, written `views/*.html`, a `finalize` receipt with all four gates at `pass` and the model's summary, with no `pr attach` and no update notice.
- `CHANGELOG.md` entries for the layer and the demo agent, and a paragraph in `docs/architecture/layers.md` beside the store-path note under `Skills`.

## Out of scope

- `pr attach` without `--dry-run`, hosted publishing (`story video`, preview servers) and `--pr <URL>` flows that read a forge through `gh`.
- Go, Rust, C/C++ and Java `java.semantic` code analysis, whose adapters spawn toolchains this layer does not compose; the `AGENTS.md` line and docs say which languages work as shipped.
- Upstream's `.agents/skills/*`, Claude Code marketplace and plugin manifests, `server.json`, `viewer/`, `website/` and the `archify-action` CI guard.
- Adding `archify` to any shipped agent other than `archify-demo`, or changing any other agent's default model.
- Composing `layers.chromium`, adding egress, or granting writes beyond what `layers.node` and `layers.git` already allow.

## Risks and unknowns

- **Chrome inside the Nix build sandbox.** The headless browser check may fail for missing user namespaces or a read-only HOME, which looks like a missing browser rather than a sandbox limit. Check: the engine materialize check runs `finalize --browser-check` with a writable `HOME`; its diagnostic names the cause. Fallback: run the check without `--browser-check`, assert `browser-check` is `not-run`, keep the browser gate in the proof run, and report it on the MR.
- **The update-check default must be what suppresses the notice.** A check that passes `--no-update-notice` proves nothing about `ARCHIFY_UPDATE_CHECK_DISABLED=1`. Check: `finalize` run through the wrapper with no such flag and no network prints no update notice. Fallback: if the notice appears or the run reaches for the network, the default is not reaching the CLI; fix the carrier (wrapper `--set-default` before the env default) instead of relaxing the check.
- **Chromium-only store and the lock's override switches.** The store's contents depend on nixpkgs' `playwright-driver.browsers.override` accepting the headless-shell switch, and the directory name on the revision read from the lock rather than a written constant. Check: the built store holds only `chromium-<revision>` for the host directory, and `ARCHIFY_CHROME` ends in that directory's `chrome`. Fallback: if the lock's override has no switch for the headless shell, accept the shell in the store and record its size on the MR; if the revision lookup comes back empty, take the revision the driver version pins and record it.
- **Chromium directory name differs per platform.** Hard-coding `chrome-linux64` breaks the `aarch64-linux` check. Check: the `ARCHIFY_CHROME` default assertion runs on both host platforms. Fallback: derive the suffix from the host platform, keeping the revision from the lock.
- **Store paths named only in config text fall out of the closure.** Secret defaults and MCP args are strings, not Nix references, so the pinned tree and the browsers store reach a remote root only if a package the root links refers to them. Check: the closure probe on the materialized `archify-demo` root lists both. Fallback: carry them through the wrapper package, never an env-only reference.
- **Harness starts the MCP server with no session variables.** The wrapper's defaults must hold when a harness starts `archify-mcp` directly; the config only names the command. Check: `tools/list` on the entry as `mcp.json` declares it, under an empty environment, answers with Archify's tools. Fallback: carry the settings in the wrapper itself rather than only in the session's secretspec defaults.
- **Free model and key on the proof run.** `z-ai/glm-5.3:free` is rate-limited and `OPENROUTER_API_KEY` may be absent. Check: the recording reaches the skill load, the four passing gates and the summary. Fallback: land the layer and its checks, report the evidence on the MR and ask a human with `mr_ask_human` rather than skipping the proof.
- **Sessions set no git identity.** The demo prompt has the model configure `user.name`/`user.email` before its first commit, as the spec's prompt does.

## Dependencies

None.

## Approach

Declare the layer the way `layers/diagram-design` does: one `fetchFromGitHub` pin feeds both skill entries and the wrapper package, which wraps the three entry points with `makeWrapper` and `--set-default` for the four settings, and keeps a `share/` link to the pinned tree so both the tree and the browser store ride in the linked package's closure. The store is the Playwright driver's browsers store with nothing but Chromium, and both the `ARCHIFY_CHROME` default and the executable resolve from the revision the lock's `playwright-driver` reports and the host platform, never a hand-written revision or directory. The `archify` skill entry takes the second branch of the skill source lookup in `modules/agent/skill-src.nix`, since the skill lives at the repo root rather than under `skills/`. The layer composes only `node` and `git`; the demo agent follows `agents/diagram-design-demo`, and the root and engine checks follow the bundled and materialized patterns already used there.

The proof surfaces are where an agent meets the layer: the root bundled check for the composed declarations, the MCP entry the config names and the closure; the engine materialized tree, run offline with a fresh HOME, for the skill files, `doctor`, preflight, code analysis, pack build, finalize and the platform-dependent setting; and the recorded demo run for the end-to-end path with a model. No check asserts upstream skill text or the CLI's command list.

Rejected: pinning the whole upstream repo or `.agents/skills/*`; composing `layers.chromium` (source build, `publish = false`); pointing `ARCHIFY_CHROME` at a system Chrome; writing the revision or platform directory by hand; carrying the pinned tree or the store only in a config string.

## Acceptance criteria

- Given an agent that composes `archify` and is materialized, its home holds `skills/archify/SKILL.md`, `skills/archify/bin/archify.mjs`, `skills/archify/mcp/server.mjs`, `skills/archify-pr/SKILL.md` and `skills/archify-pr/bin/archify-pr.mjs`, its MCP config for Claude Code and OpenCode names `archify`, and its `AGENTS.md` carries the archify line.
- Given a session composing `archify` with no environment set, it starts: the four settings come from non-required defaults, `ARCHIFY_BIN` names the pinned CLI, `ARCHIFY_CHROME` ends in `chrome-linux64/chrome` on `x86_64-linux` and `chrome-linux-arm64/chrome` on `aarch64-linux`, and the last two default to `1`.
- Given the composed layer, it composes exactly `git` and `node`, has a non-empty package list, exactly two skills in the spec's order pinned at the spec's rev and hash, one `archify` MCP entry whose command is the wrapper's `archify-mcp` with no args, and no egress or write grant of its own.
- Given the `archify` MCP entry as the materialized config names it and an environment with no session variables, a `tools/list` request on stdio answers with Archify's tools.
- Given the materialized `archify-demo` root, both the pinned CLI tree and the browsers store appear in its recursive closure, and the browsers store holds no Firefox, WebKit, FFmpeg or headless shell.
- Given a materialized session with no network, `archify doctor` reports `Archify is ready.`; on a two-commit repo `archify-pr pr preflight --repo-root . --base main --json` returns `.ok == true` and a 40-character `.headSha`; `archify code-analysis prepare` analyses the touched JS/TS files; `archify pr build --platform gitlab` writes offline `views/*.html`; and `archify finalize architecture` on the upstream example with `--browser-check` returns `.status == "pass"` and every gate `"pass"` (or, when Chrome cannot start in the build sandbox, `browser-check` is `not-run`, the MR states why, and the proof run carries the browser gate).
- Given a session composing `archify` and no network, `archify finalize` prints no update notice.
- Given `rig run archify-demo` with the spec's prompt, the recording shows the skill loading, `pr preflight` pinned SHAs, `code-analysis prepare` reporting analysed files, `pr build` writing `views/*.html`, a `finalize` receipt with all four gates at `pass` and the model's summary, with no `pr attach` and no update notice; the cast is committed and the GIF is attached to the MR.
- Given the composed workspace, the only agent that composes `archify` is `archify-demo`, `archify-demo` composes `archify`, `opencode` and `openrouter` and defaults to `openrouter/z-ai/glm-5.3:free`, and the `bundled-ponytail-layer` `onFreeModel` list includes `archify-demo`.

## Proof

- `bun run test:nix` on both root platforms: the `bundled-archify-layer` and engine `archify-layer` checks pass. Quote the closure probe listing the pinned tree and the browsers store, the `tools/list` reply, the `doctor`, `preflight`, code-analysis, `pr build` and `finalize` output, and both platforms' `ARCHIFY_CHROME` assertion. Say whether the build-sandbox `--browser-check` ran and why it did not if it did not.
- `docs/recordings/archify-demo.cast` committed and the `agg`-rendered GIF attached to the MR with a caption naming the scenario and state; quote the four gate results and a line from the model's summary.
- `CHANGELOG.md` entries and the `docs/architecture/layers.md` paragraph present as the spec names.
- If the browser check or the recording cannot run, the MR states the evidence and asks a human; the remaining checks still stand.

## Open decisions

None blocking. The Nix sandbox browser behaviour and a missing OpenRouter key are settled in this task with the evidence above.

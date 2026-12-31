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

**Outcome:** an agent composing `layers/archify` gets both upstream skills (`archify` and `archify-pr`) from one pin, an `archify` wrapper package carrying the pinned tree and a Chromium-only Playwright store in the root closure, the CLI and its stdio MCP server on `nodejs_26`, and the four non-required settings a headless session needs. `agents/archify-demo` on the free OpenRouter model records a proof run that pins a branch's base and head, analyses the touched files, builds an offline pack of diagram views and passes `archify finalize --browser-check`.

**Spec:** [trending-2026-12-31](../../../specs/trending-2026-12-31/SPEC.md), `layers/archify`.

## Problem and evidence

When a rig agent reviews or describes a merge request, it reads the diff file by file and writes prose. Nothing in rig's `layers/` maps a change onto the code structure around it: which modules it touches, what imports them, whether it adds an import cycle or a hub, which checks cover the touched code. A reviewer on a 30-file MR rebuilds that picture in its context each time, and the human reading the review gets none of it.

`layers/diagram-design` (`trending-2026-12-23`) draws a diagram the model describes and checks its geometry; it never reads the repository. Archify's PR path starts from the code: `archify pr preflight` pins base and head SHAs and returns a static receipt with a materiality verdict, `archify code-analysis prepare` parses the repo and runs coupling and complexity rules, `archify pr build --platform gitlab` writes offline `views/*.html`, and `archify finalize --browser-check` validates, renders and checks a diagram in headless Chrome with repairable diagnostics.

The 2026-12-30 trending run rejected Archify as overlapping `diagram-design`; that holds for hand-authored diagrams, not for the PR path and code analysis.

## In scope

- Opt-in `layers/archify` pinning both `archify` and `archify-pr` from `tt-a1i/archify` at one rev and hash, with one fetched tree serving the skills, the wrapper binaries, the MCP server and `share/archify`.
- An `archify` wrapper package whose `bin/archify`, `bin/archify-pr` and `bin/archify-mcp` run on `nodejs_26` with the four default settings, and which links the pinned tree so the tree rides in the root's closure.
- The Chromium-only Playwright browsers store (no Firefox, WebKit, FFmpeg or headless shell), with the executable path computed from `playwright-driver.browsersJSON.chromium.revision` and the per-host platform directory (`chrome-linux64` on `x86_64-linux`, `chrome-linux-arm64` on `aarch64-linux`), plus `procps` for the CLI's `ps`.
- Composition of `layers.node` and `layers.git` only (never `layers.chromium`, which builds from source and is unpublished).
- Four non-secret, non-required `secrets` defaults: `ARCHIFY_BIN`, `ARCHIFY_CHROME` (host-platform path), `ARCHIFY_CHROME_NO_SANDBOX=1`, `ARCHIFY_UPDATE_CHECK_DISABLED=1`.
- A stdio MCP entry `archify` running `${archify}/bin/archify-mcp` with no args and empty env.
- One mergeable `AGENTS.md` line: use `archify-pr` for branch/MR explanation, pin base and head with `git merge-base`, analyse code only for JS/TS, Python, Java or Kotlin, stop at the local pack, never `pr attach` without `--dry-run` unless asked, and run `archify finalize --browser-check` until it passes.
- `agents/archify-demo` composing `archify`, `opencode` and `openrouter` with `models.default = "openrouter/z-ai/glm-5.3:free"`, and the `onFreeModel` list in the bundled ponytail check updated for it.
- A root bundled composition check and an engine materialize check that builds the layer in the no-network Nix sandbox: files present, `archify doctor` says `Archify is ready.`, a two-commit repo's `pr preflight` returns `ok: true` and a 40-character `headSha`, `archify finalize --browser-check` on the upstream example passes (or, if Chrome cannot start in the build sandbox, runs without `--browser-check` with `browser-check` at `not-run` and says so on the MR), and the `ARCHIFY_CHROME` default points at the host-platform directory.
- A recorded proof run (`docs/recordings/archify-demo.cast` committed, `agg` GIF attached) showing the skill load, `pr preflight` pinned SHAs, `code-analysis prepare` analysed files, `pr build` written `views/*.html`, `finalize` with all four gates at `pass`, and the model's summary; no `pr attach` and no update notice.
- Docs and changelog: `CHANGELOG.md` entries for the layer and the demo agent, and a `docs/architecture/layers.md` paragraph beside the store-path note under `Skills`.

## Out of scope

- `pr attach` without `--dry-run`, hosted publishing (`story video`, preview servers) and `--pr <URL>` flows that read a forge through `gh`.
- Go, Rust, C/C++ and Java `java.semantic` code analysis (their adapters spawn toolchains this layer does not compose); the AGENTS.md line and docs say which languages work as shipped.
- Upstream's `.agents/skills/*`, Claude Code marketplace and plugin manifests, `server.json`, `viewer/`, `website/` and the `archify-action` CI guard.
- Adding `archify` to any shipped agent other than `archify-demo`.
- Composing `layers.chromium` or adding any egress grant.

## Risks and unknowns

- **Chrome inside the Nix build sandbox.** The headless browser check may fail for missing user namespaces or writable HOME/TMPDIR, which looks like a missing browser rather than a sandbox limit. Check: the engine materialize check runs `finalize --browser-check`; its diagnostic names the cause. Fallback: run the check without `--browser-check`, assert `browser-check` is `not-run`, keep the browser gate in the proof run, and report it on the MR.
- **Store paths named only in config text fall out of the closure.** Secret defaults and MCP args are strings, not Nix references, so the pinned tree and the browsers store reach a remote root only if a package the root links refers to them. Check: the closure probe on the materialized `archify-demo` root lists both. Fallback: carry them through the wrapper package, never an env-only reference.
- **Chromium directory name differs per platform.** Hard-coding `chrome-linux64` breaks the `aarch64-linux` flake check. Check: the `ARCHIFY_CHROME` default assertion on both host platforms. Fallback: derive the suffix from `hostPlatform.isAarch64`, keeping the revision from `browsersJSON`.
- **Free model and key on the proof run.** `z-ai/glm-5.3:free` is rate-limited and `OPENROUTER_API_KEY` may be absent. Check: the recording reaches the skill load, the four passing gates and the summary. Fallback: land the layer and its checks, report the evidence on the MR and ask a human with `mr_ask_human` rather than skipping the proof.
- **Sessions set no git identity.** The demo prompt has the model configure `user.name`/`user.email` before its first commit, as the spec's prompt does.

## Dependencies

None.

## Approach

Declare the layer the way `layers/diagram-design` does: one `fetchFromGitHub` pin serves both skill entries and feeds the wrapper package, which wraps the three entry points with `makeWrapper` and `--set-default` for the four settings and symlinks the pinned tree under `share/` so both the tree and the browser store ride in the linked package's closure. The `ARCHIFY_CHROME` default and the browser path both derive from the locked `playwright-driver` revision and host platform rather than a hand-written revision or directory. The `archify` skill entry takes the second branch of the skill source lookup (the skill lives at the repo root, not under `skills/`), which `modules/agent/skill-src.nix` already handles. The layer composes only `node` and `git`; the demo agent follows `agents/diagram-design-demo`, and the root and engine checks follow the bundled and materialized patterns already used for diagram-design.

The proof surfaces are where an agent meets the layer: the root bundled check for composed declarations, the `onFreeModel` list and the closure; the engine materialized tree for the skill files, MCP config, doctor, preflight, finalize and the setting default; and the recorded demo run for the end-to-end path with a model. No check asserts upstream skill text or the CLI's command list.

Rejected: pinning the whole upstream repo or `.agents/skills/*`; composing `layers.chromium` (source build, `publish = false`); pointing `ARCHIFY_CHROME` at a system Chrome; writing the revision or platform directory by hand.

## Acceptance criteria

- Given an agent that composes `archify` and is materialized, its home holds `skills/archify/SKILL.md`, `skills/archify/bin/archify.mjs`, `skills/archify/mcp/server.mjs`, `skills/archify-pr/SKILL.md` and `skills/archify-pr/bin/archify-pr.mjs`, its MCP config for Claude Code and OpenCode names `archify`, and its `AGENTS.md` carries the archify line.
- Given a session composing `archify` with no environment set, it starts: the four settings come from non-required defaults and `ARCHIFY_BIN` names the pinned CLI, `ARCHIFY_CHROME` ends in `chrome-linux64/chrome` on `x86_64-linux` and `chrome-linux-arm64/chrome` on `aarch64-linux`, and the last two default to `1`.
- Given the composed layer, it composes exactly `git` and `node`, has a non-empty package list, exactly two skills in the spec's order and pins at the spec's rev and hash, one `archify` MCP entry whose command ends in `/bin/archify-mcp`, and no egress grants.
- Given the materialized `archify-demo` root, both the pinned source store path and the browsers store path appear in its recursive closure.
- Given a materialized session offline, `archify doctor` ends with `Archify is ready.`; on a two-commit repo `archify-pr pr preflight --repo-root . --base main --json` returns `.ok == true` and a 40-character `.headSha`; and `archify finalize architecture … --json --browser-check` returns `.status == "pass"` with every gate `"pass"` (or `browser-check` is `not-run` with the MR carrying the reason and the proof run carrying the browser gate).
- Given `rig run archify-demo` with the spec's prompt, the recording shows the skill loading, `pr preflight` pinned SHAs, `code-analysis prepare` analysed files, `pr build` writing `views/*.html`, a `finalize` receipt with all four gates at `pass`, and the model's summary, with no `pr attach` and no update notice; the cast is committed and the rendered GIF attached to the MR.
- Given the composed workspace, the only agent that composes `archify` is `archify-demo`, `archify-demo` composes `archify`, `opencode` and `openrouter` and defaults to `openrouter/z-ai/glm-5.3:free`, and the `bundled-ponytail-layer` `onFreeModel` list includes `archify-demo`.
- Given `bun run test:nix`, the bundled and materialize checks pass on both root platforms.

## Proof

- `bun run test:nix` log: the `bundled-archify-layer` and engine `archify-layer` check assertions passing, including the closure probe listing the pinned source and browsers store, the `doctor`/`preflight`/`finalize` output, and the per-platform `ARCHIFY_CHROME` assertion; note whether the build-sandbox `--browser-check` ran and why otherwise.
- `docs/recordings/archify-demo.cast` committed and the `agg`-rendered GIF attached to the MR with a caption naming the scenario and state.
- `CHANGELOG.md` and `docs/architecture/layers.md` updated as the spec names.
- If the browser check or the recording cannot run, the MR states the evidence and asks a human; the remaining checks still stand.

## Open decisions

None blocking. The Nix sandbox browser behaviour and a missing OpenRouter key are settled in this task with the evidence above.

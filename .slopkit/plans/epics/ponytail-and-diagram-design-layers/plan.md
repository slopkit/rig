---
title: Ponytail and diagram-design rig layers
status: "status::draft"
kind: epic
spec: trending-2026-12-23
source_mr_iid: 182
split_from_mr_iid: 182
mr_iid: 186
---
# Ponytail and diagram-design rig layers

**Outcome:** An agent that composes the new `ponytail` layer makes the smallest complete change and reviews a diff or a whole repo against an ordered checklist, and an agent that composes `diagram-design` draws an architecture, sequence or flow diagram as one HTML + SVG file, checks its geometry without looking at it, and exports a PNG. Both layers are opt-in, pinned to upstream revs, carry one mergeable `AGENTS.md` line in place of upstream's hooks, each has a demo agent on a free OpenRouter model with a recorded proof run, and no other shipped agent composes either layer.

**Spec:** `.slopkit/specs/trending-2026-12-23/SPEC.md` (merged, spec MR !182). It holds the pins, the nixpkgs attribute versions, the licence check, the proof prompts and the out-of-scope list. This plan does not restate them.

**Delivery shape:** the spec sized this work small and called for one task per layer. A spec split opens one work item, so this is one epic whose plan holds those two tasks. The layers share only the `layers/openrouter` model entry, so they stay two tasks and the Playwright work in the second cannot hold back the first.

## Problem and evidence

**ponytail.** Rig's pinned skills cover planning, requesting review, security and prose, but nothing tells a coding agent to reuse what the repo already has, to skip unrequested options, or to leave one test on risky new logic. Nothing gives a reviewer an ordered checklist (correct, safe, holds under load, tested, fast, lean) where every finding names a concrete failing case. Upstream's rules are always-on through a JS plugin and Node hooks, which rig does not run: a layer has to deliver them as skills plus a line in the mergeable `AGENTS.md` and the command files each harness reads.

**diagram-design.** No layer in this repo draws a diagram file; an agent explaining an architecture in an MR, spec or doc page falls back to Mermaid or ASCII. `layers/` holds 40 layers and none draws or checks a diagram, and none ships a harness command file (`.opencode/command/` or `.claude/commands/`) either, so both layers set that convention and there is no in-repo precedent to copy. A headless agent cannot look at what it drew, so overlapping labels, connectors that end in empty space and text cut off at the viewBox edge go unnoticed. The upstream skill ships checkers that measure each defect and a PNG exporter, but the exporter needs a Python Playwright package and a Chromium revision that match, and the skill's example files link Google Fonts that change text widths when they fail to load.

`layers/openrouter` lists three models today and no free line; the spec recorded `z-ai/glm-5.3:free` with zero price and `tools` in its supported parameters on 2026-12-23. The scan that picked these two layers is under Further Notes in the spec; every rejected candidate there stays rejected.

## What the epic delivers

- **`layers/ponytail`:** the four pinned ponytail skills (`ponytail`, `ponytail-review`, `ponytail-audit`, `ponytail-debt`), the upstream OpenCode command files, `compose = [ layers.git ]`, and a one-line mergeable `AGENTS.md` telling the agent to apply `ponytail` at `full` level to coding work and `ponytail-review` to reviews. No Claude command files (Claude Code already exposes each skill as `/<skill-name>`), no hooks, no packages of its own.
- **`layers/diagram-design`:** the pinned `diagram-design` skill directory, a Python interpreter that can import `playwright.sync_api`, the Chromium-only Playwright browsers store available in the session (declared through two non-required secret defaults and carried in the agent's store closure, so a remote runtime that copies only the closure still has it), the stdio MCP server `diagram-design` with its `check`, `render` and `export` tools, the upstream export and import command files for both Claude Code and OpenCode, egress allowed to the two Google Fonts hosts, and a one-line mergeable `AGENTS.md` (draw with the skill, run its checks before handing a file over, take the default skin in an unattended session and say so).
- **`agents/ponytail-demo` and `agents/diagram-design-demo`:** each composes its layer with `opencode` and `openrouter` and sets the model to the free GLM line added to `layers/openrouter`; `ponytail-demo` also composes `python` for the repo its prompt seeds.
- **Proof:** one recorded demonstration per demo agent, showing the skill loading and its output, with the cast committed and a GIF attached to the task MR.

## Out of scope

Everything under Out of Scope in the spec: `ponytail-task-to-pr`, `ponytail-gain`, `ponytail-help`, ponytail's Node hooks and OpenCode plugin, diagram-design `doctor.md`, `profile.md` and `report_issue.py`, the upstream repo-root helpers, and adding either layer to a shipped agent. Upstream skill text is never asserted in a check.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | A ponytail layer pushes a coding agent to the smallest change and reviews a diff against a fixed checklist | — | An agent composing `ponytail` starts with the four skills, the four OpenCode command files, and an `AGENTS.md` line sending coding work to `ponytail` at `full` level and reviews to `ponytail-review`. `agents/ponytail-demo` runs on the new free OpenRouter model and its recording shows the review report and a smaller diff after the fix. The repo's own validation accepts the layer. |
| 2 | A diagram-design layer draws, checks and exports a diagram an agent can attach to an MR | 1 | An agent composing `diagram-design` starts with the skill, its references and scripts, a `python3` that imports `playwright.sync_api`, the Chromium store its env points at present in its store closure, the `diagram-design` MCP server answering on `check`, `render` and `export`, the export and import commands for both harnesses, and the diagram `AGENTS.md` line. `agents/diagram-design-demo` records a run that loads the skill, runs `check`, and exports a PNG on the unattended default skin. |

Task 1 owns the `layers/openrouter` model entry, which is the one shared change, and settles whether OpenCode 2.5.1 reads `.opencode/command/` before task 2 ships its command files the same way.

## Risks that shape the split

- **Playwright browser revision.** The Python package (1.65.3) and the driver (1.65.2) differ in patch version. Only a real render proves the pinned Chromium matches; task 2 owns the risk and proves it in the Nix sandbox, which also proves the render needs no Google Fonts. If the render fails, task 2 tries `passthru.browsers` and otherwise reports the mismatch on its MR rather than shipping a layer whose exporter is broken.
- **The browser store must be in the agent's closure.** A runtime copies only the agent root's closure (plus home) into its own store and binds that store at `/nix/store`; an env default naming a store path outside the closure resolves to a missing directory on every runner but the build host. Task 2 owns it: the browsers path has to reach the session through the layer's package closure, not only through the secret default, and the proof inspects the agent root's `nix path-info --recursive` for it.
- **Chromium's own sandbox.** `playwright.chromium.launch()` inside a Nix build sandbox and inside a bwrap user-namespace session can fail to start Chromium for want of a sandbox, and that failure reads like a revision mismatch. Task 2 owns it and its check separates the two causes before it changes the pin or the browser set.
- **OpenCode command directory.** Upstream ponytail ships commands under `command/` (singular) and no layer ships command files today. Whether the pinned OpenCode reads that name is settled by a materialize check, not guessed, and task 1's answer is what task 2's diagram command files follow.
- **Free model on the proof runs.** A `:free` line is rate-limited and its tool calling decides whether a recording completes; `OPENROUTER_API_KEY` comes from secretspec and may not be in a task's session. A task that cannot record on the pinned free model, or cannot see the key, keeps the layer and its checks landing and reports the evidence on its MR, asking a human rather than skipping the proof or switching models.
- **Browser closure size.** `diagram-design` pulls a Chromium-only Playwright browser store into the session root. It is opt-in and on no shipped agent, so it costs only the demo agent and the checks that build it.

## Acceptance criteria

- Given an agent that composes `ponytail` and is materialized, when it starts, `skills/{ponytail,ponytail-review,ponytail-audit,ponytail-debt}/SKILL.md` and `.opencode/command/{ponytail,ponytail-review,ponytail-audit,ponytail-debt}.md` exist in its home, and its `AGENTS.md` carries one line sending coding work to `ponytail` at `full` level and reviews to `ponytail-review`.
- Given an agent that composes `diagram-design` and is materialized, when it starts, `skills/diagram-design/{SKILL.md,references/,scripts/,assets/}` exist, both harness command directories hold the export command and the four import commands, and its `AGENTS.md` carries the one-line diagram instruction.
- Given such a session, when `python3 -c 'import playwright.sync_api'` runs it exits 0; when `scripts/export_png.py` runs on the upstream architecture example with no network it writes a non-empty PNG; and `$PLAYWRIGHT_BROWSERS_PATH` names a directory that exists inside the runtime's store because the browser path is in the agent's closure.
- Given such a session, when `scripts/self_check.py` runs on the upstream example HTML it exits 0.
- Given the `diagram-design` MCP entry's command and args, when a JSON-RPC `tools/list` request is written to its stdin, the reply names `check`, `render` and `export`.
- Given a session composing `diagram-design`, its sandbox grants egress to `fonts.googleapis.com` and `fonts.gstatic.com` and adds no other network grant.
- Given `rig run ponytail-demo` with the spec's prompt, when the recording ends, it shows the `ponytail-review` report (`What this change does:`, numbered findings, `Verdict:`) and a smaller diff after the fix.
- Given `rig run diagram-design-demo` with the spec's prompt, when the recording ends, it shows the skill loading, the `check` result, the default skin taken without asking, and the exported `.png` path.
- Given the repo with both layers landed, `bun run test:nix` passes, with a bundled check per layer (ponytail: compose exactly `git` and the four pinned skills; diagram-design: packages non-empty, one pinned skill, MCP entry whose args end in `scripts/mcp_server.py`) and the engine materialize checks included.
- No shipped agent other than the two demos composes either layer, and no licence notice changes.

## Proof

- `bun run test:nix` logs: the two bundled checks' assertions and the engine materialize checks for each layer, including `self_check.py` exiting 0 and `export_png.py` writing a non-empty file in the Nix sandbox (no network, so the render needs no Google Fonts).
- The closure probe: `nix path-info --recursive` on the materialized `diagram-design` agent root lists the store path `PLAYWRIGHT_BROWSERS_PATH` names.
- The MCP probe: piping `{"jsonrpc":"2.0","id":1,"method":"tools/list"}` into the layer's command and args and quoting the reply.
- Each demo MR carries `docs/recordings/<name>-demo.cast`, the `agg`-rendered GIF attached with a caption naming the scenario and screen, and a green pipeline on the MR.

## Open decisions

None blocking the split. The Playwright revision match, the Chromium sandbox start, the browser path's place in the closure and the OpenCode command directory are settled inside their tasks with the evidence named above.

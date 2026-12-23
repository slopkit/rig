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

**diagram-design.** No layer in this repo draws a diagram file; an agent explaining an architecture in an MR, spec or doc page falls back to Mermaid or ASCII. A headless agent cannot look at what it drew, so overlapping labels, connectors that end in empty space and text cut off at the viewBox edge go unnoticed. The upstream skill ships checkers that measure each defect and a PNG exporter, but the exporter needs a Python Playwright package and a Chromium revision that match, and the skill's example files link Google Fonts that change text widths when they fail to load.

The scan that picked these two is recorded under Further Notes in the spec; every rejected candidate there stays rejected.

## What the epic delivers

- **`layers/ponytail`:** the four pinned ponytail skills (`ponytail`, `ponytail-review`, `ponytail-audit`, `ponytail-debt`), the upstream OpenCode command files, `compose = [ layers.git ]`, and a one-line mergeable `AGENTS.md` telling the agent to apply `ponytail` at `full` level to coding work and `ponytail-review` to reviews. No Claude command files (Claude Code already exposes each skill as `/<skill-name>`), no hooks, no packages of its own.
- **`layers/diagram-design`:** the pinned `diagram-design` skill directory, a Python interpreter that can import `playwright.sync_api`, the Chromium-only Playwright browsers store pointed at by two non-required secret defaults, the stdio MCP server `diagram-design` with its `check`, `render` and `export` tools, the upstream export and import command files for both Claude Code and OpenCode, egress allowed to the two Google Fonts hosts, and a one-line mergeable `AGENTS.md` (draw with the skill, run its checks before handing a file over, take the default skin in an unattended session and say so).
- **`agents/ponytail-demo` and `agents/diagram-design-demo`:** each composes its layer with `opencode` and `openrouter` and sets the model to the free GLM line added to `layers/openrouter`; `ponytail-demo` also composes `python` for the repo its prompt seeds.
- **Proof:** one recorded demonstration per demo agent, showing the skill loading and its output, with the cast committed and a GIF attached to the task MR.

## Out of scope

Everything under Out of Scope in the spec: `ponytail-task-to-pr`, `ponytail-gain`, `ponytail-help`, ponytail's Node hooks and OpenCode plugin, diagram-design `doctor.md`, `profile.md` and `report_issue.py`, the upstream repo-root helpers, and adding either layer to a shipped agent. Upstream skill text is never asserted in a check.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | A ponytail layer pushes a coding agent to the smallest change and reviews a diff against a fixed checklist | — | An agent composing `ponytail` materializes the four skills and the OpenCode commands, its `AGENTS.md` tells it to apply `ponytail` at `full` level and `ponytail-review` to reviews, and `agents/ponytail-demo` runs on the new free OpenRouter model with a recording that shows the review report and a smaller diff after the fix. The root and engine flake checks prove the compose, the skills and the command files. |
| 2 | A diagram-design layer draws, checks and exports a diagram an agent can attach to an MR | 1 | An agent composing `diagram-design` materializes the skill with its references and scripts, has a `python3` that imports `playwright.sync_api` and renders the upstream example to a non-empty PNG with no network, gets the `diagram-design` MCP server answering on `check`, `render` and `export`, and ships its export and import commands for both harnesses. `agents/diagram-design-demo` records a run that loads the skill, runs the `check` tool and exports a PNG. Both bundled checks and the engine checks pass. |

Task 1 owns the `layers/openrouter` model entry, which is the one shared change, and settles whether OpenCode 2.5.1 reads `.opencode/command/` before task 2 ships its command files the same way.

## Risks that shape the split

- **Playwright browser revision.** The Python package (1.65.3) and the driver (1.65.2) differ in patch version. Only a real render proves the pinned Chromium matches; task 2 owns the risk and proves it in the Nix sandbox, which also proves the render needs no Google Fonts. If the render fails, task 2 tries `passthru.browsers` and otherwise reports the mismatch on its MR rather than shipping a layer whose exporter is broken.
- **OpenCode command directory.** Upstream ponytail ships commands under `command/` (singular). Whether the pinned OpenCode reads that name is settled by a materialize check, not guessed, and task 1's answer is what task 2's diagram command files follow.
- **No OpenRouter key in a run.** A proof run needs `OPENROUTER_API_KEY` from secretspec. A task whose session cannot see it asks a human on its MR instead of skipping the recording; the layer and its checks still land either way.
- **Browser closure size.** The diagram-design layer pulls a Playwright browser closure into the session root. It is opt-in and on no shipped agent, so it costs only the demo agent and the checks that build it.

## Acceptance criteria

- Given an agent that composes `ponytail` and is materialized, when it starts, the four `skills/<name>/SKILL.md` files and `.opencode/command/ponytail-review.md` exist in its home, and its `AGENTS.md` carries the ponytail line.
- Given an agent that composes `diagram-design` and is materialized, when it starts, `skills/diagram-design/{SKILL.md,scripts/self_check.py,references/}` exist, its `python3 -c 'import playwright.sync_api'` exits 0, `self_check.py` on the upstream example HTML exits 0, and `export_png.py` writes a non-empty PNG with no network.
- Given the `diagram-design` MCP server command and args from the layer, when a JSON-RPC `tools/list` request is piped into it, the reply names `check`, `render` and `export`.
- Given `rig run ponytail-demo` with the spec's prompt, when the recording ends, it shows the `ponytail-review` report (`What this change does:`, numbered findings, `Verdict:`) and a smaller diff after the fix.
- Given `rig run diagram-design-demo` with the spec's prompt, when the recording ends, it shows the skill loading, the `check` findings or their empty result, and the exported `.png` path.
- Given both layers on a checkout, when `bun run test:nix` runs, the root `bundled-ponytail-layer` and `bundled-diagram-design-layer` checks and the engine layer checks pass.
- No shipped agent other than the two demos composes either layer, and no licence notice changes.

## Proof

- `bun run test:nix`: the two bundled checks assert the compose list, the skills' repo, rev and skill name, the non-empty package set of diagram-design and the MCP entry whose args end in `scripts/mcp_server.py`; the engine checks materialize each layer and run `self_check.py` and `export_png.py` in the sandbox.
- The MCP probe: piping `{"jsonrpc":"2.0","id":1,"method":"tools/list"}` into the layer's command and args and quoting the reply.
- Each demo MR carries `docs/recordings/<name>-demo.cast`, the `agg`-rendered GIF attached to the MR, and the pipeline green on its checks.

## Open decisions

None blocking. The Playwright revision match and the OpenCode command directory are settled inside their tasks with the evidence named above.

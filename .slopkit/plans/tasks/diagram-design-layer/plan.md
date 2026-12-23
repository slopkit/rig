---
title: A diagram-design layer draws, checks and exports a diagram an agent can attach to an MR
status: "status::draft"
kind: task
parent: ponytail-and-diagram-design-layers
spec: trending-2026-12-23
source_mr_iid: 186
split_from_mr_iid: 186
mr_iid: 188
---
# A diagram-design layer draws, checks and exports a diagram an agent can attach to an MR

**Outcome:** an agent composing `layers/diagram-design` starts with the diagram-design skill, a `python3` that imports `playwright.sync_api`, a Chromium browser store present in its own store closure, the `diagram-design` MCP server answering `check`, `render` and `export`, the export and import commands for Claude Code and OpenCode, egress to the two Google Fonts hosts, and an `AGENTS.md` line telling it to run the checks before handing a diagram over. `agents/diagram-design-demo` records a run that loads the skill, checks geometry and exports a PNG.

**Spec:** [trending-2026-12-23](../../specs/trending-2026-12-23/SPEC.md), `layers/diagram-design`.

## Problem and evidence

No layer in this repo draws or checks a diagram file, so an agent explaining an architecture or a migration falls back to Mermaid or ASCII. A headless agent cannot see what it drew: overlapping labels, connectors ending in empty space and text clipped at the viewBox edge go unnoticed. Upstream diagram-design ships `self_check.py`, `verify_geometry.py` and `export_png.py`, plus an unattended mode that takes the default skin and says so, but `export_png.py` needs a Python Playwright package whose Chromium revision matches, and its example HTML links Google Fonts that change text widths when they fail to load. No layer here ships harness command files for both Claude Code and OpenCode.

## In scope

- An opt-in `layers/diagram-design` that pins the `diagram-design` skill from `cathrynlavery/diagram-design` at the spec's rev and hash, and declares its own Python interpreter with Playwright instead of composing `layers.python`.
- The Chromium-only Playwright browsers store, exposed through two non-required secret defaults (`PLAYWRIGHT_BROWSERS_PATH`, `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS`) and carried in the agent's package closure so a remote runtime that copies only the closure still has the directory.
- A stdio MCP entry named `diagram-design` that runs the layer's Python on the pinned tree's `scripts/mcp_server.py`.
- The upstream export command and four import commands delivered as Claude Code and OpenCode command files, sourced from the pinned tree. No `doctor.md`, `profile.md` or `report_issue.py`.
- Egress allowed to `fonts.googleapis.com` and `fonts.gstatic.com` and nothing else added.
- One mergeable `AGENTS.md` line about drawing with the skill, checking before handing over, and taking the default skin when unattended.
- A `diagram-design-demo` agent composing the layer with `opencode` and `openrouter` on the free model line.
- A bundled composition check, an engine materialize check that runs the skill's own self-check and PNG export inside the Nix sandbox, an MCP `tools/list` probe, a closure probe, and the recorded proof run with its cast and GIF.

## Out of scope

- `commands/doctor.md`, `commands/profile.md`, `scripts/report_issue.py` and the upstream repo-root helpers.
- Composing `layers.python`, `layers.chromium` or `layers."agent-browser"`: Playwright launches the revision its driver pins.
- Adding the openrouter model line (task 1 owns it) and adding either layer to a shipped agent other than the demo.
- Asserting upstream skill text in any check.

## Risks and unknowns

- **Playwright revision match.** nixpkgs' Python package (1.65.3) and driver (1.65.2) differ in patch version. Check: `export_png.py` on the upstream example inside the Nix sandbox (which has no network, so it also proves the render needs no Google Fonts). Fallback: use `passthru.browsers` if present, else land the layer and report the mismatch on the MR rather than shipping a broken exporter.
- **Chromium's own sandbox.** Chromium may refuse to start inside a Nix build sandbox or a bwrap user-namespace session, and that failure reads like a revision mismatch. Check: an error that names the sandbox versus one that names a missing revision; the task separates the two before changing a pin.
- **Browser store in the closure.** A runtime binds only the agent root's closure at `/nix/store`; a secret default naming a store path outside it resolves to a missing directory on every runner but the build host. Check: `nix path-info --recursive` on the materialized agent root lists the store path `PLAYWRIGHT_BROWSERS_PATH` names.
- **Free model on the proof run.** The `:free` GLM line is rate-limited and the API key may be absent. Check: the recording reaching the skill load, the `check` result and the exported PNG path. Fallback: land the layer and its checks, report on the MR and ask a human.
- **Command directory.** The diagram command files follow the directory name task 1 settled for the pinned OpenCode; the Claude side has the `commands/` name the harness module reads.
- **Closure size.** The Chromium-only store enlarges the demo agent's root closure; it stays opt-in and on no shipped agent.

## Dependencies

Blocked by the ponytail task (MR in this epic): it adds the OpenRouter free model line this demo sets and settles the OpenCode command directory name these command files follow. Nothing else can run in parallel with it.

## Approach

Declare the layer like `layers/hunt` does for a tool with a pinned source tree and a default-valued non-required secret: one pinned source serves both the skill and the MCP server path, the interpreter with Playwright comes from its own package list, and the browsers store is referenced from the package closure as well as the env default so a closure-only copy carries it. The MCP entry reuses the same interpreter and path. Checks prove the full path an agent follows: materialize the agent, run its self-check and PNG export, list the MCP tools over stdio, and list the root's closure.

## Acceptance criteria

- Given an agent that composes `diagram-design` and is materialized, its home holds `skills/diagram-design/SKILL.md`, `references/`, `scripts/` and `assets/`, both `.claude/commands/` and the OpenCode command directory hold the export command and the four import commands, and its `AGENTS.md` carries the diagram line.
- Given such a session, `python3 -c 'import playwright.sync_api'` exits 0.
- Given such a session, running `scripts/self_check.py` on the upstream architecture example exits 0, and `scripts/export_png.py` on it writes a non-empty PNG with no network.
- Given the materialized agent root, `$PLAYWRIGHT_BROWSERS_PATH` names a directory that exists and its store path is in the root's recursive closure.
- Given the MCP entry's command and args, a JSON-RPC `tools/list` request on its stdin answers naming `check`, `render` and `export`.
- Given a session composing `diagram-design`, its sandbox grants egress to `fonts.googleapis.com` and `fonts.gstatic.com` and adds no other network grant.
- Given `rig run diagram-design-demo` with the spec's prompt, the recording shows the skill loading, the `check` result, the default skin taken without asking, and the exported `.png` path.
- Given the repo's Nix checks, the bundled diagram-design check (packages non-empty, exactly one pinned skill, MCP entry whose args end in `scripts/mcp_server.py`), the engine materialize checks and the existing checks pass, and no shipped agent other than the demo composes the layer.

## Proof

- `bun run test:nix` log: the bundled check's assertions and the engine materialize check's `self_check.py` exit 0 and non-empty PNG output in the sandbox.
- The closure probe: `nix path-info --recursive` on the materialized diagram-design agent root lists the store path `PLAYWRIGHT_BROWSERS_PATH` names.
- The MCP probe: `tools/list` reply quoted, naming the three tools.
- The committed `docs/recordings/diagram-design-demo.cast` and the `agg`-rendered GIF attached with a caption naming the scenario and screen.
- If the browser revision or the sandbox blocks the render, or the recording cannot run, the MR states the evidence and asks a human; the layer's checks and probes still stand.

## Open decisions

None blocking. The revision match and the Chromium sandbox are settled inside this task with the evidence above.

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

**Outcome:** an agent composing `layers/diagram-design` starts with the diagram-design skill, a `python3` that imports `playwright.sync_api`, a Chromium browser store its own store closure carries, the `diagram-design` MCP server answering `check`, `render` and `export`, the export and four import commands as Claude Code and OpenCode command files, egress to the two Google Fonts hosts, and an `AGENTS.md` line telling it to run the checks before handing a diagram over. `agents/diagram-design-demo` records a run that loads the skill, checks geometry and exports a PNG on the unattended default skin.

**Spec:** [trending-2026-12-23](../../../specs/trending-2026-12-23/SPEC.md), `layers/diagram-design`.

## Problem and evidence

No layer in this repo draws or checks a diagram file, and none ships a harness command file (`layers/`, `modules/` and `agents/` contain no `.opencode/command/` or `.claude/commands/` reference). An agent explaining an architecture or a migration in an MR falls back to Mermaid or ASCII. A headless agent cannot see what it drew, so overlapping labels, connectors ending in empty space and text clipped at the viewBox edge go unnoticed.

Upstream `cathrynlavery/diagram-design` ships the skill, `self_check.py`, `verify_geometry.py`, `export_png.py`, a stdio MCP server and an unattended mode that takes the default skin and says so. Importing it as-is breaks in four places the layer has to answer:

- `export_png.py` and `export_pdf.py` import `playwright.sync_api` and launch Playwright's Chromium, so the Python Playwright package and the driver's pinned browser revision must agree.
- Its example HTML links Google Fonts; when the faces fail to load, text widths change and so does the geometry the checkers measure.
- The MCP server needs an interpreter that can import Playwright and a path into the pinned tree.
- The command files and the skill live in one fetched tree, but each harness reads commands from its own directory.

## In scope

- An opt-in `layers/diagram-design` pinning `skills/diagram-design` from `cathrynlavery/diagram-design` at the spec's rev and hash, with one fetched tree serving both the skill pin and the MCP server path.
- Its own Python interpreter with Playwright, declared as a layer package; `layers.python` is not composed because its plain `python3` cannot import `playwright`.
- A Chromium-only Playwright browsers store. Two non-required secret defaults name it and the host-requirement skip (`PLAYWRIGHT_BROWSERS_PATH`, `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS`), and the store is carried in the agent's package closure so a runtime that copies only the root's closure still has the directory.
- A stdio MCP entry named `diagram-design` running the layer's Python on the pinned tree's `scripts/mcp_server.py`.
- The upstream export command and four import commands delivered to `.claude/commands/` and to the OpenCode command directory task 1 settled, sourced from the pinned tree rather than copied into this repo. No `doctor.md`, `profile.md` or `report_issue.py`.
- Sandbox egress allowed to `fonts.googleapis.com` and `fonts.gstatic.com`; no other network grant added.
- One mergeable `AGENTS.md` line: draw with the skill, run its checks before handing a file over, and in an unattended session take the default skin and say so.
- `agents/diagram-design-demo` composing the layer with `opencode` and `openrouter`, on the free GLM line task 1 adds.
- A bundled composition check, an engine materialize check that runs the skill's own self-check and a PNG export inside the Nix sandbox, an MCP `tools/list` probe, a closure probe, and the recorded proof run with its cast and GIF.

## Out of scope

- `commands/doctor.md`, `commands/profile.md`, `scripts/report_issue.py` and the upstream repo-root helpers.
- Composing `layers.python`, `layers.chromium` or `layers."agent-browser"`: Playwright launches the revision its driver pins.
- Adding the free OpenRouter model line (task 1 owns it) and adding either new layer to a shipped agent other than the demo.
- Asserting upstream skill text in any check.

## Risks and unknowns

- **Playwright revision match.** nixpkgs' Python package (1.65.3) and driver (1.65.2) differ in patch version. Check: `export_png.py` renders the upstream example inside the Nix sandbox. Fallback: use `python3Packages.playwright.passthru.browsers` if present, else land the layer and report the mismatch on the MR rather than shipping a broken exporter.
- **Chromium's start environment.** Chromium needs a writable HOME/TMPDIR (and possibly `/dev/shm`) and may refuse its own sandbox inside a Nix build sandbox or a bwrap user-namespace session; that error reads like a revision mismatch. The example also sits in the read-only materialized store tree while the exporter writes beside its source, so a check must work on a writable copy. Check: the sandbox export run copies the example out with a writable HOME, and the error text names the environment (sandbox, shared memory, write permission) versus a missing browser revision; the two are separated before any pin changes. Fallback: supply the environment the run needs, or report the failure on the MR.
- **Store paths named only in config text fall out of the closure.** `buildEnv` links only `/bin`, `/usr`, `/lib` and `/etc`, and a store path that appears in a secretspec default string or an MCP args string is not a Nix reference. Listing the browser store in `packages`, or only naming its path in the env default, therefore does not carry it — nor the fetched tree holding `mcp_server.py` — in the closure a remote runtime copies. Check: `nix path-info --recursive` on the materialized agent root lists the browsers store path and the store path the MCP args name. Fallback: carry each through a package the root links, never an env-only or string-only reference.
- **Command files delivered from the pinned tree.** Materialize reads `files` content at eval time, so a file sourced from a `fetchFromGitHub` output forces a build during evaluation; the store also has to keep the files where each harness reads them. Check: materialize the demo agent in a store that has not built the fetched tree, and the home holds the five command files under both directories. Fallback: deliver them as store links or through a materialize generator's `sourceFiles`, which copies from the store without reading at eval.
- **Command directory name.** The OpenCode directory is whatever task 1 settled for OpenCode 2.5.1; the Claude Code side uses `.claude/commands/`. Check: the materialize check finds every command where the harness reads it. Fallback: follow task 1's answer, not the upstream layout.
- **Free model on the proof run.** The `:free` GLM line is rate-limited and `OPENROUTER_API_KEY` may be absent. Check: the recording reaches the skill load, the `check` result and the exported `.png` path. Fallback: land the layer and its checks, report the evidence on the MR and ask a human.
- **Closure size.** The Chromium-only browser store enlarges the demo agent's root closure. The layer stays opt-in and on no shipped agent.

## Dependencies

Ordered after the ponytail task of this epic (no MR yet). It adds the `layers/openrouter` free line the demo agent sets and settles the OpenCode command directory these command files follow. The layer, its interpreter, browser store, MCP entry, `AGENTS.md` line and all probes can be built and proven without either; only the demo agent's model line, the command directory name and the recording wait, and the branch rebases onto that task before merge.

## Approach

Declare the layer the way `layers/hunt` does for a tool with a pinned source and a default-valued non-required secret: one `fetchFromGitHub` serves the skill pin (`repo`, `rev`, `hash`, `skill`) and the MCP entry's script path, so one store tree covers both. The interpreter comes from the layer's own `packages` (Playwright included) rather than `layers.python`; the browsers store is named in the env defaults and reached from the root's package closure, because the default is only a string the runtime resolves and the closure is what a remote runner copies. The MCP entry is stdio with the layer's interpreter as `command` and the pinned script as its single `arg`. The five command files and the mergeable `AGENTS.md` line arrive through the layer's file mechanism from the pinned tree.

The proof surfaces are where an agent meets the layer: the root flake's bundled layer check for the composed declarations, the engine's materialize checks for the home the skill and commands land in, the sandbox render for the exporter inside a no-network build, the stdio MCP probe for `tools/list`, and the closure query of the materialized root for the store paths the config text names. A recording on the demo agent is the end-to-end proof with a model.

Rejected: copying the upstream commands or skill text into this repo (upstream updates and licence drift, and the check must not assert upstream text); pointing at a system Chromium or `layers.chromium` (Playwright launches only the revision its driver pins); supplying the browser path only through the secret default (misses the closure on any runner but the build host).

## Acceptance criteria

- Given an agent that composes `diagram-design` and is materialized, its home holds `skills/diagram-design/SKILL.md`, `references/`, `scripts/` and `assets/`, `.claude/commands/` and the OpenCode command directory each hold the export command and the four import commands, and its `AGENTS.md` carries the diagram line.
- Given such a session with no environment set, it still starts: both Playwright variables come from their non-required defaults and no host credential is required.
- Given such a session, `python3 -c 'import playwright.sync_api'` exits 0.
- Given such a session, running the skill's `self_check.py` on the upstream architecture example exits 0.
- Given such a session where the Google Fonts hosts are unreachable, `export_png.py` on a writable copy of the upstream architecture example still writes a non-empty PNG.
- Given the materialized agent root, the store path `PLAYWRIGHT_BROWSERS_PATH` names exists in it, and both that path and the store path the MCP args name appear in the root's recursive closure.
- Given the MCP entry's command and args, a JSON-RPC `tools/list` request on its stdin answers naming `check`, `render` and `export`.
- Given a session composing `diagram-design`, its sandbox grants egress to `fonts.googleapis.com` and `fonts.gstatic.com` and no other network grant.
- Given the composed layer, it declares a non-empty package list, exactly one pinned skill (`diagram-design` at the spec's repo and rev) and a `diagram-design` MCP entry whose args end in `scripts/mcp_server.py`.
- Given `rig run diagram-design-demo` with the spec's prompt, the recording shows the skill loading, the `check` result, the default skin taken without asking, and the exported `.png` path.
- No shipped agent other than `agents/diagram-design-demo` composes the layer, and the demo composes `opencode` and `openrouter` on the free GLM line.

## Proof

- `bun run test:nix` log: the bundled check's assertions and the engine materialize check's `self_check.py` exit 0 plus a non-empty PNG from the sandbox run, with the writable copy and HOME it used quoted.
- The closure probe: `nix path-info --recursive` on the materialized `diagram-design` agent root, listing both the browsers store path and the store path the MCP args name.
- The MCP probe: the `tools/list` reply quoted, naming `check`, `render` and `export`.
- The materialized home listing the five command files under both directories and the `AGENTS.md` line.
- `docs/recordings/diagram-design-demo.cast` committed and the `agg`-rendered GIF attached with a caption naming the scenario and screen.
- If the browser revision or the sandbox blocks the render, or the recording cannot run, the MR states the evidence and asks a human; the layer's checks and probes still stand.

## Open decisions

None blocking. The revision match, the Chromium start environment, the closure carriage and the command directory are settled inside this task with the evidence above.

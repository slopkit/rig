---
title: A ponytail layer makes a coding agent choose the smallest change and review a diff against a fixed checklist
status: "status::draft"
kind: task
parent: ponytail-and-diagram-design-layers
spec: trending-2026-12-23
source_mr_iid: 186
split_from_mr_iid: 186
mr_iid: 187
---
# A ponytail layer makes a coding agent choose the smallest change and review a diff against a fixed checklist

**Outcome:** an agent composing `layers/ponytail` starts with the four ponytail skills and their OpenCode command files, carries an `AGENTS.md` line that sends coding work to `ponytail` at `full` level and reviews to `ponytail-review`, and `agents/ponytail-demo` records a review that finds real issues and a smaller diff after the fix. `layers/openrouter` lists the new free model the demo runs on.

**Spec:** [trending-2026-12-23](../../specs/trending-2026-12-23/SPEC.md), `layers/ponytail` and OpenRouter model.

## Problem and evidence

Rig's pinned skills cover planning, requesting review, security and prose, but nothing tells a coding agent to reuse what the repo already has, skip unrequested options, or leave one test on risky new logic, and nothing gives a reviewer an ordered checklist (correct, safe, holds under load, tested, fast, lean) whose findings each name a concrete failing case. Upstream ponytail delivers its rules as an OpenCode JS plugin and Node hooks, which rig does not run, so the layer has to carry them as skills plus a mergeable `AGENTS.md` line and the harness command files.

Two facts are unproven in the repo today. No layer ships harness command files under `.opencode/command/` (or `.claude/commands/`), and upstream ponytail names its OpenCode directory `command/` (singular): whether the pinned OpenCode 2.5.1 reads that name is settled in this task, not guessed. `layers/openrouter` lists three models and no free line; the demo agent needs `z-ai/glm-5.3:free`, which the spec observed with zero price and `tools` support on 2026-12-23.

## In scope

- An opt-in `layers/ponytail` that pins the four skill directories (`ponytail`, `ponytail-review`, `ponytail-audit`, `ponytail-debt`) from `DietrichGebert/ponytail` at the spec's rev and hash, composes only `git`, ships no packages, hooks, MCP, secrets or egress grants, and carries one mergeable `AGENTS.md` line.
- The four upstream OpenCode command files delivered as layer files at the relative path OpenCode 2.5.1 actually reads, sourced from the pinned tree rather than vendored into this repo. No Claude command files: Claude Code already exposes each skill as `/<skill-name>`.
- The `z-ai/glm-5.3:free` model line in `layers/openrouter`.
- A `ponytail-demo` agent composing the layer with `opencode`, `openrouter` and `python`, with its model set to the free line.
- A bundled composition check and a materialize check for the layer, plus the recorded proof run with its cast committed and a GIF attached to the MR.

## Out of scope

- Upstream ponytail's Node hooks and OpenCode plugin, and `ponytail-task-to-pr`, `ponytail-gain`, `ponytail-help`.
- Asserting upstream skill text in any check.
- Adding `ponytail` to any shipped agent other than `ponytail-demo`.
- `layers/diagram-design` and its command files (task 2 follows this task's command-directory answer).

## Risks and unknowns

- **OpenCode command directory name.** Upstream ships `command/` and no layer here has shipped command files, so the pinned OpenCode's lookup path is unproven. Check: a materialized ponytail agent under the pinned OpenCode shows whether the command file is found where it lands; fallback is the `commands/` directory name the spec allows.
- **Free model on the proof run.** A `:free` line is rate-limited, its tool calling decides whether a recording completes, and `OPENROUTER_API_KEY` may not be in the task session. Check: the recording reaching the review report and the fix. Fallback: land the layer and its checks, report what blocked the recording on the MR and ask a human rather than switching model or skipping the proof.
- **Mergeable `AGENTS.md` line.** The line composes with every other layer's `AGENTS.md`; check is the materialized file carrying it merged in compose order.

## Dependencies

None. It owns the shared `layers/openrouter` model entry, so task 2 (diagram-design) is blocked by it.

## Approach

Declare the layer the way `layers/worktrunk` does: a `layer` module exporting description, compose, pinned skills, files and nothing else, with a thin flake wrapper. Let the existing skill pin mechanism fetch the GitHub tree; the command files are layer `files` entries pointing into that same pinned tree, so no upstream text is copied into this repo. The demo agent sits beside the other demo agents under `agents/`, and the materialize check proves what an agent's home actually contains.

## Acceptance criteria

- Given an agent that composes `ponytail` and is materialized, when it starts, `skills/ponytail/SKILL.md`, `skills/ponytail-review/SKILL.md`, `skills/ponytail-audit/SKILL.md` and `skills/ponytail-debt/SKILL.md` exist in its home.
- Given the same agent, the four OpenCode command files exist at the directory name the pinned OpenCode reads, and no `.claude/commands/` file is added.
- Given the same agent, its `AGENTS.md` carries the ponytail line sending coding work to `ponytail` at `full` and reviews to `ponytail-review`, merged with the other composed lines.
- Given the catalog, `ponytail` composes exactly `git` (base prepended as for every agent), `openrouter` lists the free model with its display name, and no shipped agent other than `ponytail-demo` composes `ponytail`.
- Given `rig run ponytail-demo` with the spec's prompt, the recording shows the `ponytail-review` report (`What this change does:`, numbered findings, `Verdict:`) and a smaller diff after the fix.
- Given the repo's Nix checks, the bundled ponytail check and the engine materialize check pass alongside the existing checks, and no check asserts upstream skill text.

## Proof

- `bun run test:nix` log showing the bundled check's assertions (compose exactly `git`; four skills with the pinned repo, rev and per-skill name) and the materialize check's assertions on skills, commands and `AGENTS.md`.
- The committed `docs/recordings/ponytail-demo.cast` plus the `agg`-rendered GIF attached to the MR with a caption naming the scenario and screen; quote the review report lines and the before/after diff size.
- If the recording could not run, the MR states what blocked it and asks a human; the checks still stand.

## Open decisions

None blocking. The command directory name is settled by the materialize check, and a proof the session cannot record is raised with a human on the MR.

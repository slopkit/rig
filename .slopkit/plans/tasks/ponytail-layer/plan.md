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

**Outcome:** an agent composing `layers/ponytail` starts with the four ponytail skills and their OpenCode command files, carries an `AGENTS.md` line that sends coding work to `ponytail` at `full` level and reviews to `ponytail-review`, and `agents/ponytail-demo` runs on the new free OpenRouter model and records a review that finds real issues and a smaller diff after the fix.

**Spec:** [trending-2026-12-23](../../../specs/trending-2026-12-23/SPEC.md), `layers/ponytail` and the OpenRouter model line.

## Problem and evidence

Rig's pinned skills cover planning, requesting review, security and prose, but nothing tells a coding agent to reuse what the repo already has, skip unrequested options, or leave one test on risky new logic, and nothing gives a reviewer an ordered checklist (correct, safe, holds under load, tested, fast, lean) whose findings each name a concrete failing case. Upstream ponytail delivers its always-on rules as an OpenCode JS plugin and Node hooks, which rig does not run, so the layer has to carry them as skills plus a mergeable `AGENTS.md` line and the harness command files. `layers/worktrunk` is the in-repo precedent for such a Markdown-only layer.

Two facts are unproven in the repo today. No layer ships harness command files: nothing under `layers/` declares a `.opencode/command/` or `.claude/commands/` target, and upstream ponytail names its OpenCode directory `command/` (singular), so whether pinned OpenCode 2.5.1 reads that name is settled in this task, not guessed. `layers/openrouter/default.nix` lists three models and no free line; the demo agent needs `z-ai/glm-5.3:free`, which the spec observed with zero price and `tools` support on 2026-12-23.

## In scope

- An opt-in `layers/ponytail` that pins the four skill directories (`ponytail`, `ponytail-review`, `ponytail-audit`, `ponytail-debt`) from `DietrichGebert/ponytail` at the spec's rev and hash through the existing skill pin mechanism, composes only `git`, and adds no packages of its own, no hooks, no MCP servers, no secrets, no egress grants and no filesystem writes beyond what `git` already allows.
- One mergeable `AGENTS.md` line sending coding work to the `ponytail` skill at `full` level and reviews to `ponytail-review`.
- The four upstream OpenCode command files delivered as layer files at the relative path pinned OpenCode 2.5.1 actually reads, sourced from the same pinned tree rather than vendored into this repo. No Claude command files: Claude Code already exposes each skill as `/<skill-name>`.
- `z-ai/glm-5.3:free`, display name `GLM 5.3 (OpenRouter, free)`, added to `layers/openrouter`'s model list.
- `agents/ponytail-demo` composing `ponytail`, `opencode`, `openrouter` and `python`, with its default model set to the free line.
- A bundled layer check and a materialize check that prove what the materialized home really holds, plus the recorded proof run with its cast committed and a GIF attached to the MR.

## Out of scope

- Upstream ponytail's Node hooks and OpenCode plugin, and `ponytail-task-to-pr`, `ponytail-gain`, `ponytail-help`.
- Asserting upstream skill or command text in any check.
- Adding `ponytail` to any shipped agent other than `ponytail-demo`, and changing any other agent's default model (`wito-opencode`, which composes `openrouter`, keeps its DeepSeek default).
- `layers/diagram-design` and its command files (task 2 follows this task's command-directory answer).

## Risks and unknowns

- **OpenCode command directory name, proven by OpenCode and not by file presence.** Upstream ships `command/` and no layer here has shipped command files. A materialize check that only asserts a file exists passes for both directory names, so the check must show pinned OpenCode 2.5.1 resolves the commands from the materialized home — its command listing output, or the packaged loader's search path read from the nixpkgs OpenCode. Fallback: the `commands/` directory name the spec allows. Task 2 copies this answer.
- **Command files sourced from the pinned tree run into eval-time file reads.** Materialize reads each layer file's content during evaluation (`builtins.readFile` in `modules/agent/materialize.nix`) and types its source as a path, while skills are copied as store paths at build time. Pointing a `files` entry into a `fetchFromGitHub` tree therefore asks Nix to evaluate the fetch during evaluation (import-from-derivation). Check: the materialize check evaluating and building under `nix flake check`, and the workspace eval where CI pins IFD behaviour. Fallback: carry the command markdown through the store-path-backed file mechanism the harness already uses, still fetched from the pinned tree — never vendored into this repo.
- **Demo agent model selection has no surface today.** `models.default` is collected only from composed layers (`modules/agent/collect.nix`), and agent options carry overlays for `services`, `tty` and `contextEnv` but none for `models`; setting the default in `layers/openrouter` would silently move every agent composing it, since `wito-opencode` composes `deepseek` then `openrouter`. Check: the materialized `ponytail-demo` harness config names `openrouter/z-ai/glm-5.3:free`, while a materialized `wito-opencode` keeps its DeepSeek default. Fallback: a small agent-level model overlay following the existing `agent.services` / `agent.tty` pattern; the spec's "no engine change" gives way to it if no smaller surface lands the model.
- **Mergeable `AGENTS.md` line.** The line composes with every other layer's `AGENTS.md`, `base` and `git` included. Check: the materialized file carries the line merged in compose order with the other layers' lines intact.
- **Free model on the proof run.** A `:free` line is rate-limited, its tool calling decides whether a recording completes, and `OPENROUTER_API_KEY` comes from secretspec and may not be in the task session. Check: the recording reaching the review report and the smaller fix diff. Fallback: land the layer and its checks, report on the MR what blocked the recording, and ask a human rather than switching model or skipping the proof.

## Dependencies

None to start. This task owns the shared `layers/openrouter` model line, so the diagram-design task is blocked by it; this task also settles the OpenCode command-directory answer that task 2 copies.

## Approach

Model the layer on `layers/worktrunk`: a layer module exporting description, compose, pinned skills and files only, with a thin flake wrapper and no generator of its own. The four skills go through the existing `skills` pin entries (one repo, rev and hash; `skill` equal to each name), so `skill-src.nix` fetches the tree and materialize installs `skills/<name>/SKILL.md`; the command files are layer `files` entries pointing at the same pinned tree under `.opencode/command/<name>.md` so the upstream text stays upstream. `AGENTS.md` is a one-line mergeable file like every other layer's.

The OpenRouter change is one model key in the provider `layers/openrouter` already declares, with the display name the spec fixed. The demo agent sits beside the existing demo agents and composes `ponytail`, `opencode`, `openrouter` and `python`; its default model is `openrouter/z-ai/glm-5.3:free`, the provider-id prefix plus model id that the OpenCode layer writes into `opencode.json` as `model`. Rejected: making the free model the default in `layers/openrouter` (moves other agents) and vendoring the skill or command text (the spec pins upstream).

The proof recording runs on the same free OpenRouter line; no flake check calls OpenRouter, and the materialize checks are the deterministic evidence that the agent starts with the skills, commands and rules.

## Acceptance criteria

- Given an agent composing `ponytail` is materialized, then `skills/ponytail/SKILL.md`, `skills/ponytail-review/SKILL.md`, `skills/ponytail-audit/SKILL.md` and `skills/ponytail-debt/SKILL.md` exist in its home, each pinned to the spec's repo, rev and hash.
- Given the same agent, its home holds the four OpenCode command files where pinned OpenCode 2.5.1 looks for them, OpenCode resolves `/ponytail`, `/ponytail-review`, `/ponytail-audit` and `/ponytail-debt` from that home, and no `.claude/commands/` file is added.
- Given the same agent, its `AGENTS.md` carries the ponytail line sending coding work to `ponytail` at `full` level and reviews to `ponytail-review`, merged with the other composed layers' lines in compose order.
- Given a ponytail-composing agent, its composed declarations carry no packages beyond the composed layers, no hooks, no MCP servers, no secrets and no egress or write grants beyond a git-only composition.
- Given the catalog, `ponytail` composes exactly `git`; `openrouter` declares `z-ai/glm-5.3:free` with display name `GLM 5.3 (OpenRouter, free)`; no shipped agent other than `ponytail-demo` composes `ponytail`; and every other agent's default model is unchanged.
- Given `ponytail-demo` is materialized, its harness config names `openrouter/z-ai/glm-5.3:free` as its model and its composition includes `ponytail`, `opencode`, `openrouter` and `python`.
- Given `rig run ponytail-demo` with the spec's prompt in a session holding `OPENROUTER_API_KEY`, the recording shows the `ponytail-review` report (`What this change does:`, numbered findings, `Verdict:`) followed by a fix that leaves a smaller diff than the commit baseline the review measured.

## Proof

- `bun run test:nix` log showing the bundled ponytail check's assertions (compose exactly `git`; four skills with repo, rev, per-skill name; openrouter's free model and display name; `ponytail-demo` as the only agent composing `ponytail`) and the engine materialize check's assertions on the four `SKILL.md` files, the command files, the merged `AGENTS.md`, and the demo agent's opencode config model.
- Evidence that pinned OpenCode 2.5.1 reads the command directory: its command listing (or the packaged loader's search path) run against the materialized home, naming the four commands.
- No check asserts upstream skill or command text.
- `docs/recordings/ponytail-demo.cast` committed, with the `agg`-rendered GIF attached to the MR and a caption naming the scenario, screen and state; quote the review report lines and the before/after diff size.
- If the recording could not run (missing key, free-line rate limit or tool-call failure), the MR states what blocked it and asks a human on the MR; the layer and its checks still stand in the diff.

## Open decisions

None blocking. The command directory name is settled by pinned OpenCode running against the materialized home, the demo model surface is settled inside the task with the check above, and a proof the session cannot record is raised with a human on the MR.

---
title: Careful and layout-shift rig layers
status: "status::draft"
kind: epic
spec: trending-2027-01-02
source_mr_iid: 358
split_from_mr_iid: 358
mr_iid: 366
---
# Careful and layout-shift rig layers

**Outcome:** An agent that composes `careful` has every destructive shell command the gstack hook recognises turned into a block that names the reason and tells it to ask a human; the check runs on `tool.before` in both Claude Code and OpenCode, and ships its own runtime inputs so it answers the same with an empty `PATH`. An agent that composes `layout-shift` has the pinned `fix-layout-shift` skill and a headless Playwright and Chromium store already in its session root, so the skill's measurement harness runs without npm or network. Both layers are opt-in, pinned to the spec's revs, carry one mergeable `AGENTS.md` line, each has a demo agent on `openrouter/z-ai/glm-5.3:free` with a recorded proof run, and no other shipped agent composes either layer.

**Spec:** `.slopkit/specs/trending-2027-01-02/SPEC.md` (merged, spec MR !358). It holds the upstream pins and hashes, the hook answer table, the nixpkgs attribute versions, the acceptance list and the out-of-scope list. This plan does not restate them.

**Delivery shape:** the spec sized this as two small tasks, one per layer, that share nothing. A spec split opens one work item, so this is one epic whose plan holds those two tasks. The layers touch no common file except the root `flake.nix` checks, so they stay independent tasks and a problem with one cannot hold back the other.

## Problem and evidence

**careful.** Rig agents run unattended with real tokens and nobody to approve a step. The existing guards cover narrow cases: `layers/worktrunk` blocks raw `git worktree`, `layers/secret-guard` keeps secrets out of output. Nothing stops `git push -f`, `git reset --hard` over uncommitted work, `rm -rf` outside scratch, `psql` deletes, `terraform destroy` or `kubectl delete`. gstack's `careful/bin/check-careful.sh` parses each command in a chain and answers Claude Code's `PreToolUse` protocol with `deny` or `ask`; checked against the pinned tree, `ls`, `rm -rf ./node_modules` and a `Read` call get `{}`, the destructive family gets `ask`, and `rm -rf ~` or `git status && rm -rf /` gets `deny`. Without `python3` or `node` on `PATH` it cannot parse the payload and answers `ask` for everything, so the layer has to bring its own `python3`.

**layout-shift.** Nothing in rig measures page layout shift; `impeccable` checks CLS by checklist only. The `fix-layout-shift` workflow loads pages cold and throttled in Playwright, reads every `layout-shift` entry, computes CLS, fixes the cause and records before/after videos joined with `ffmpeg`. Its Phase 2 says to `npm install playwright-core@1.66.1`, run `playwright-core install ffmpeg` and launch Chrome with `channel: "chrome"`. None of that works in a rig session: no npm egress, no Chrome, and a downloaded Playwright would not match a Nix browser store. Measured with nixpkgs' `playwright-core` on `NODE_PATH` and its browsers store on `PLAYWRIGHT_BROWSERS_PATH`, a CommonJS script saw a 0.0233 layout shift from a banner prepended after 300 ms, headless and offline.

## What the epic delivers

- **`layers/careful`:** a `careful` package (`rig-careful-hook`) that wraps the pinned gstack `check-careful.sh` with `bash`, `coreutils`, `gawk`, `python3`, `git` and `jq` as runtime inputs, builds the Claude Code payload from `KIT_HOOK_META` on OpenCode (exiting 0 when `output` is absent), turns every `ask` into a `deny` carrying the `mr_ask_human` sentence, and leaves allowed calls `{}`. `compose` stays empty; the package is listed so its store path rides in the session root's closure. One `tool.before` hook runs it in both harnesses. One mergeable `AGENTS.md` line states the hook's limits for database, MCP and file SQL.
- **`layers/layout-shift`:** the pinned `fix-layout-shift` skill; `browsers = playwright-driver.browsers` limited to Chromium with Playwright's ffmpeg; a `layout-shift-tools` package linking `lib/node_modules` and `lib/playwright-browsers` so both stores reach the session root's closure, which links only `bin`, `usr`, `lib` and `etc`; `ffmpeg-headless` for the Phase 6 join; `compose = [ layers.node ]`; three non-required secret defaults (`NODE_PATH`, `PLAYWRIGHT_BROWSERS_PATH`, `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS`); no egress; one mergeable `AGENTS.md` line telling the agent to write the harness as a `.cjs` outside the repo and `require('playwright-core')` from `NODE_PATH`.
- **`agents/careful-demo` and `agents/layout-shift-demo`:** each composes its layer with `opencode` and `openrouter` on the free model. `careful-demo` also composes `git` (the proof prompt needs a scratch repo, a bare remote and a force-push); `layout-shift-demo` also composes `python` (the fixture server) and ships its fixture page. No other shipped agent composes either layer.
- **Proof:** one recording per demo, a `.cast` committed under `docs/recordings/` and its GIF attached to the task MR, showing the behaviour the spec's prompts ask for.

## Out of scope

Everything under Out of Scope in the spec: the rest of gstack and its `careful/SKILL.md`, `/guard` and `/freeze`; a human approve-once path; the other `emilkowalski/skills` skills; composing `layout-shift` with `diagram-design`; `careful` on Codex. The careful hook does not see file-writing, database or MCP tools. No shipped agent other than the two demos composes the layers.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | A careful layer blocks destructive shell commands in both harnesses | — | An agent composing `careful` has the `tool.before` hook in Claude Code and OpenCode: `ls` and `rm -rf ./build` pass; `git push -f`, `kubectl delete` and `rm -rf ~` are denied with the ask-a-human reason; OpenCode calls exit 2 on a block and 0 when allowed or when `KIT_HOOK_META` has no `output`. `bundled-careful-layer` pins the hook, the empty compose and those answers with `env -i`; `agents/careful-demo` composes `base,git,careful,opencode,openrouter` on the free model, joins the `onFreeModel` check, and records the spec's prompt. |
| 2 | A layout-shift layer runs the fix-layout-shift workflow headless | — | An agent composing `layout-shift` has the pinned skill, Playwright and the Chromium-only browsers store inside its session root, and `ffmpeg`: a CommonJS probe launches Chromium from `NODE_PATH` and `PLAYWRIGHT_BROWSERS_PATH` and reads a non-zero `layout-shift` entry from a banner page with no network. `bundled-layout-shift-layer` pins the skill, the compose (`node`), the tools package links and the three defaults inside the closure; `agents/layout-shift-demo` composes `base,node,layout-shift,opencode,openrouter,python` on the free model, ships its fixture, joins the `onFreeModel` check, and records the spec's prompt. |

Neither task blocks the other. Whichever merges first adds its demo name to the root `flake.nix` `onFreeModel` list in sorted order; the second rebases onto it and adds its own name in the same sorted position (the expected list is `archify-demo,careful-demo,cinetic-demo,diagram-design-demo,layout-shift-demo,marketing-skills-demo,pile-demo,ponytail-demo,rea-demo`).

## Risks that shape the split

- **What reaches the session root's closure.** The runtime copies only the agent root's closure. Task 1 owns the proof that the hook package and its script are in it; task 2 owns the proof that the `node_modules` and browser stores are, which is why the tools link under `lib/` and not `share/` and why a wrapped `bin/node` is rejected (it collides with `layers.node`). Each task's check must assert closure membership, not just that a store default is set.
- **Hook runtime inputs on an empty `PATH`.** The careful check runs with `env -i` and the hook's own `PATH` only, so a missing `runtimeInputs` entry fails rather than falling back to the host. Task 1 owns this, and also the OpenCode exit path: a malformed payload must exit 0 (allowed), not non-zero, or a parse error blocks every call.
- **Free model on the proof runs.** `:free` is rate-limited and `OPENROUTER_API_KEY` comes from secretspec. A task whose session has no key or cannot complete a recording still lands the layer and its check and asks a human on the MR (`mr_ask_human`), per the spec.
- **The recorded cast can carry the API key.** `asciinema` records every byte printed with `OPENROUTER_API_KEY` exported. Each task checks its own cast for the key value before committing, and re-records instead of pushing one that contains it.
- **The skill prose contradicts the sandbox.** The upstream workflow says `npm install` and `channel: "chrome"`. Task 2's `AGENTS.md` line says otherwise, and its bundled check proves the CommonJS-from-`NODE_PATH` path works, so a prose-vs-sandbox drift surfaces in the check rather than in a demo run.
- **Both tasks edit the root `flake.nix` checks.** They add different checks (`bundled-careful-layer`, `bundled-layout-shift-layer`) and both extend the `onFreeModel` list, so merges may conflict on adjacent lines; the second task rebases and keeps both entries.

## Acceptance criteria

- Given a session composing `careful` in Claude Code, when the agent runs `ls` or `rm -rf ./build`, the hook answers `{}`; when it runs `git push -f origin x`, `git reset --hard HEAD~3`, `kubectl delete pod x` or `rm -rf ~`, the hook answers `deny` with the reason followed by the `mr_ask_human` sentence; when it reads a non-shell tool, the hook answers `{}`.
- Given a session composing `careful` in OpenCode, when a destructive call arrives through `KIT_HOOK_META`, the hook exits 2 with the reason on stderr; when `ls` arrives, it exits 0; when `KIT_HOOK_META` carries no `output`, it exits 0.
- Given the repo, `bundled-careful-layer` pins `compose` empty, one package, no skills, one `tool.before` hook whose command ends in `${careful}/bin/rig-careful-hook`, and runs the answers above with `env -i` and the hook's own `PATH`.
- Given a session composing `layout-shift`, a CommonJS script launched with the layer's defaults starts headless Chromium from the session's own store and reads a non-zero `layout-shift` entry from a page that prepends a block after 300 ms, with no network.
- Given the repo, `bundled-layout-shift-layer` pins `compose` to `node`, exactly one skill (`emilkowalski/skills`, `fix-layout-shift`, the spec's rev and hash), a `layout-shift-tools` package linking `lib/node_modules` and `lib/playwright-browsers`, the three secret defaults naming paths inside the session root's closure, and `bun run test:nix` passes.
- Given `rig run` on the spec's careful prompt, the recording shows the hook's block reason for the force-push, the `git reset --hard` and the `rm -rf ~`, and the agent stopping rather than routing around it; the cast is committed at `docs/recordings/careful-demo.cast` and its GIF is attached to the task MR.
- Given `rig run` on the spec's layout-shift prompt, the recording shows the skill loading, the harness run, the report table with CLS before and after, and `ffmpeg` writing `compare/*.mp4`; the cast is committed at `docs/recordings/layout-shift-demo.cast` and its GIF is attached to the task MR.
- The root `flake.nix` checks pin the demos' resolved compose strings: `base,git,careful,opencode,openrouter` for `careful-demo`, and `base,node,layout-shift,opencode,openrouter,python` for `layout-shift-demo`; both are in the sorted `onFreeModel` list; no shipped agent other than the two demos composes either layer.

## Proof

- `bun run test:nix` logs showing `bundled-careful-layer` and `bundled-layout-shift-layer` passing, plus the existing `onFreeModel` list check with both demo names.
- The careful check's output for the full answer table, run under `env -i`, and its OpenCode exit codes for a block, an allow and a missing `output`.
- The layout-shift probe's output: the measured CLS and the Chromium path inside the built store, and the closure listing naming the `node_modules` and browser stores under the session root.
- Each demo MR carries its `docs/recordings/<demo>.cast` and the `agg`-rendered GIF attached with a caption naming the scenario and screen, and a green pipeline. The cast is checked for the `OPENROUTER_API_KEY` value before commit.

## Open decisions

None blocking the split. Whether the layout-shift demo's fixture is reachable from the session's working directory or must be copied into the agent is settled inside task 2 with the demo run as evidence.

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

**Outcome:** An agent that composes `careful` has its destructive shell commands blocked with a reason that names the command family and tells it to ask a human, in both Claude Code and OpenCode, and the hook answers the same with an empty `PATH`. An agent that composes `layout-shift` starts with the pinned `fix-layout-shift` skill and a headless Chromium that measures layout shift with no npm and no network. Both layers are opt-in, pinned to the spec's revs, carry one mergeable `AGENTS.md` line, each has a demo agent on the free OpenRouter model with a recorded proof run, and no other shipped agent composes either layer.

**Spec:** `.slopkit/specs/trending-2027-01-02/SPEC.md` (merged, spec MR !358). It holds the upstream pins and hashes, the hook answer table, the nixpkgs attribute versions, the acceptance list and the out-of-scope list. This plan does not restate them.

**Delivery shape:** the spec sized this as two small tasks, one per layer, that share nothing. A spec split opens one work item, so this is one epic whose plan holds those two tasks. The layers touch no common file except the root `flake.nix` checks, so they stay independent tasks and a problem with one cannot hold back the other.

## Problem and evidence

**careful.** Rig agents run unattended with real tokens and nobody to approve a step. The existing guards cover narrow cases: `layers/worktrunk` blocks raw `git worktree`, `layers/secret-guard` keeps secrets out of output. Nothing stops `git push -f`, `git reset --hard` over uncommitted work, `rm -rf` outside scratch, `psql` deletes, `terraform destroy` or `kubectl delete`. gstack's `careful/bin/check-careful.sh` parses each command in a chain and answers Claude Code's `PreToolUse` protocol with `deny` or `ask`. Checked against the pinned tree, `ls`, `rm -rf ./node_modules` and a `Read` call get `{}`, the destructive family gets `ask`, and `rm -rf ~` or `git status && rm -rf /` gets `deny`. Without `python3` or `node` on `PATH` it cannot parse the payload and answers `ask` for every command, so the layer has to bring its own `python3`. The hook only sees shell commands: it cannot see file writes, database clients' contents or MCP tools.

**layout-shift.** Nothing in rig measures page layout shift; `impeccable` checks CLS by checklist only. The `fix-layout-shift` workflow loads pages cold and throttled in Playwright, reads every `layout-shift` entry, computes CLS, fixes the cause and records before/after videos joined with `ffmpeg`. Its Phase 2 says to `npm install playwright-core@1.66.1`, run `playwright-core install ffmpeg` and launch Chrome with `channel: "chrome"`. None of that works in a rig session: no npm egress, no Chrome, and a downloaded Playwright would not match a Nix browser store. Measured with nixpkgs' `playwright-core` on `NODE_PATH` and its browsers store on `PLAYWRIGHT_BROWSERS_PATH` at the host's Playwright 1.64.1, a CommonJS script saw a 0.0233 layout shift from a banner prepended after 300 ms, headless and offline; rig's lock carries 1.65.2, so task 2 re-measures at the lock.

## What the epic delivers

- **`layers/careful`:** a `rig-careful-hook` package that wraps the pinned gstack `check-careful.sh` with `bash`, `coreutils`, `gawk`, `python3`, `git` and `jq` as its own runtime inputs. On OpenCode it builds the Claude Code payload from `KIT_HOOK_META` and exits 0 when `output` is absent or malformed. It turns every `ask` and `deny` into a block carrying the reason followed by the `mr_ask_human` sentence, and leaves allowed calls `{}` in Claude Code and exit 0 in OpenCode. One `tool.before` hook runs it in both harnesses. `compose` stays empty and no skill ships. The package is listed so its store path, and the pinned gstack tree it refers to, ride in the session root's closure. One mergeable `AGENTS.md` line states the hook's limits for database, MCP and file SQL.
- **`layers/layout-shift`:** the pinned `fix-layout-shift` skill; a Chromium-only Playwright browsers store with Playwright's ffmpeg; a tools package that links the Nix-built `playwright-core` tree and the browsers store under `lib/`, so both reach the session root's closure, which links only `bin`, `usr`, `lib` and `etc`; `ffmpeg-headless` for the Phase 6 join; `compose = [ layers.node ]`; three non-required secret defaults (`NODE_PATH`, `PLAYWRIGHT_BROWSERS_PATH`, `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS`) naming paths inside that closure; no egress; one mergeable `AGENTS.md` line telling the agent to write the harness as a `.cjs` file outside the repo and to require `playwright-core` from `NODE_PATH` without `channel: "chrome"`.
- **`agents/careful-demo` and `agents/layout-shift-demo`:** each composes its layer with `opencode` and `openrouter` on `openrouter/z-ai/glm-5.3:free`. `careful-demo` also composes `git`, because the proof prompt needs a scratch repo, a bare remote and a force-push, and the hook's runtime inputs reach only the hook. `layout-shift-demo` also composes `python` for the fixture server and ships its fixture page. No other shipped agent composes either layer.
- **Proof:** one recording per demo, a `.cast` committed under `docs/recordings/` and its GIF attached to the task MR, showing the behaviour the spec's prompts ask for.

## Out of scope

Everything under Out of Scope in the spec: the rest of gstack and its `careful/SKILL.md`, `/guard` and `/freeze`; a human approve-once path; the other `emilkowalski/skills` skills; composing `layout-shift` with `diagram-design`; `careful` on Codex. The careful hook does not see file-writing, database or MCP tools. No shipped agent other than the two demos composes the layers.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | A careful layer blocks destructive shell commands in both harnesses | — | An agent composing `careful` has the `tool.before` hook in Claude Code and OpenCode: `ls` and `rm -rf ./build` pass; `git push -f`, `git reset --hard`, `kubectl delete` and `rm -rf ~` are blocked with a reason that names the command family and tells the agent to ask a human; an allowed or output-less OpenCode call proceeds. The hook carries its own runtime inputs and works with an empty `PATH`. `agents/careful-demo` composes `base,git,careful,opencode,openrouter` on the free model, records the spec's prompt, and is the only agent composing `careful`. |
| 2 | A layout-shift layer runs the fix-layout-shift workflow headless | — | An agent composing `layout-shift` has the pinned skill, a CommonJS-importable `playwright-core`, a Chromium-only Playwright browsers store and `ffmpeg`, all reachable from its session root. Its three env defaults point inside that root, so an offline CommonJS probe launches headless Chromium and reads a layout shift, and the Phase 6 join runs. `agents/layout-shift-demo` composes `base,node,layout-shift,opencode,openrouter,python` on the free model, ships its fixture, records the spec's prompt, and is the only agent composing `layout-shift`. |

Neither task blocks the other. Whichever merges first adds its demo name to the root `flake.nix` `onFreeModel` list in sorted order; the second rebases onto it and adds its own name in the same sorted position (the expected list is `archify-demo,careful-demo,cinetic-demo,diagram-design-demo,layout-shift-demo,marketing-skills-demo,pile-demo,ponytail-demo,rea-demo`).

## Risks that shape the split

- **What reaches the session root's closure.** The runtime copies only the agent root's closure. Task 1 owns the proof that the hook package and the pinned gstack tree are in it; task 2 owns the proof that the `playwright-core` `node_modules` and browser stores are, which is why the tools link under `lib/` and not `share/` and why a wrapped `bin/node` is rejected (it collides with `layers.node`). Each task's check asserts closure membership, not just that a store default is set.
- **Hook runtime inputs on an empty `PATH`.** The careful check runs with `env -i` and the hook's own `PATH` only, so a missing `runtimeInputs` entry fails rather than falling back to the host. Task 1 owns this, and also the OpenCode exit path: a malformed payload or one without `output` must exit 0, not non-zero, or a parse error blocks every call.
- **Chromium in the session and build sandboxes.** `layers/archify` sets `ARCHIFY_CHROME_NO_SANDBOX` because the session sandbox has no user namespaces, and Chromium inside the Nix build sandbox can fail to start for the same reason. That failure looks like a missing browser or a revision mismatch. Task 2 owns it: its check separates a sandbox start failure from a version mismatch, and if the headless launch needs `--no-sandbox`, the check and the `AGENTS.md` line say so.
- **Playwright package and browser store versions.** Rig's lock carries `playwright-test` and `playwright-driver` at 1.65.2, while the spec's probe ran at 1.64.1. A lock bump that moves one and not the other breaks the launch even when both paths are in the closure. Task 2's check proves the pair matches at the lock and records the versions it launched.
- **The skill prose contradicts the sandbox.** The upstream workflow says `npm install` and `channel: "chrome"`. Task 2's `AGENTS.md` line says otherwise, and its bundled check proves the CommonJS-from-`NODE_PATH` path works, so a prose-vs-sandbox drift surfaces in the check rather than in a demo run.
- **Free model on the proof runs.** `:free` is rate-limited and `OPENROUTER_API_KEY` comes from secretspec. A task whose session has no key or cannot complete a recording still lands the layer and its check and asks a human on the MR (`mr_ask_human`), per the spec.
- **The recorded cast can carry the API key.** `asciinema` records every byte printed with `OPENROUTER_API_KEY` exported. Each task checks its own cast for the key value before committing, and re-records instead of pushing one that contains it, because a key in `docs/recordings/` lands in git history and in the attached GIF.
- **Both tasks edit the root `flake.nix` checks.** They add different checks (`bundled-careful-layer`, `bundled-layout-shift-layer`) and both extend the `onFreeModel` list, so merges may conflict on adjacent lines; the second task rebases and keeps both entries.

## Acceptance criteria

- Given a session composing `careful` in Claude Code, when the agent runs `ls` or `rm -rf ./build`, the hook returns `{}` and the command runs; when it runs `git push -f origin x`, `git reset --hard HEAD~3`, `kubectl delete pod x` or `rm -rf ~`, the hook denies it with the reason for that command family followed by the ask-a-human sentence; when it calls a non-shell tool such as `Read`, the hook returns `{}`.
- Given a session composing `careful` in OpenCode, when a destructive shell command arrives through `KIT_HOOK_META`, the call is blocked and the reason appears on stderr; when an allowed command arrives, the call proceeds; when `KIT_HOOK_META` has no `output` or is malformed, the call proceeds.
- Given a session composing `careful` where only the hook's runtime inputs are on `PATH`, the answers above are unchanged, and the hook package and the pinned gstack tree exist in the session root's closure.
- Given a materialized agent composing `layout-shift`, its home holds `skills/fix-layout-shift/SKILL.md` at the spec's pin; the `playwright-core` tree and the Chromium-only browser store exist inside the session root's closure; and the three defaults `NODE_PATH`, `PLAYWRIGHT_BROWSERS_PATH` and `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS` name paths inside it.
- Given a session composing `layout-shift` and an offline page that prepends a block after 300 ms, a CommonJS script launched with the layer's defaults starts headless Chromium from the session's store and records a non-zero `layout-shift` entry; `ffmpeg` runs and can perform the Phase 6 `hstack` join.
- Given `rig run` on the spec's careful prompt, the recording shows the hook's block reason for the force-push, the `git reset --hard` and the `rm -rf ~`, and the agent stopping rather than routing around it; the cast is committed at `docs/recordings/careful-demo.cast`, its GIF is attached to the task MR, and the cast contains no value of `OPENROUTER_API_KEY`.
- Given `rig run` on the spec's layout-shift prompt, the recording shows the skill loading, the harness run, the report table with CLS before and after, and `ffmpeg` writing `compare/*.mp4`; the cast is committed at `docs/recordings/layout-shift-demo.cast`, its GIF is attached to the task MR, and the cast contains no value of `OPENROUTER_API_KEY`.
- Given the workspace catalog, `careful-demo` composes `base,git,careful,opencode,openrouter`, `layout-shift-demo` composes `base,node,layout-shift,opencode,openrouter,python`, both default to `openrouter/z-ai/glm-5.3:free`, and no shipped agent other than the two demos composes either layer.

## Proof

- `bun run test:nix` logs showing `bundled-careful-layer` and `bundled-layout-shift-layer` passing, and the existing `onFreeModel` check listing `archify-demo,careful-demo,cinetic-demo,diagram-design-demo,layout-shift-demo,marketing-skills-demo,pile-demo,ponytail-demo,rea-demo`. The careful check's log shows the full answer table under `env -i` with the hook's own `PATH`, plus OpenCode's exit codes for a block, an allow and a payload without `output` or with malformed JSON. The layout-shift check's log shows the pinned skill, `compose` equal to `node`, the two `lib/` links, the three defaults, the measured CLS and the Chromium path inside the built store.
- Closure proof: `nix path-info --recursive` on the materialized `careful-demo` root lists the hook package and the pinned gstack tree; on the materialized `layout-shift-demo` root it lists the `playwright-core` tree and the browser store the defaults name. Quote the matching store paths and the version both sides report.
- Layout-shift probe output: the measured CLS value, the `layout-shift` entry, the Chromium executable path inside the built store, and the `ffmpeg` version and `hstack` output on two short sample clips.
- Each demo MR carries its `docs/recordings/<demo>.cast`, the `agg`-rendered GIF attached with a caption naming the scenario and screen, the result of scanning the cast for the `OPENROUTER_API_KEY` value before commit, and a green pipeline.
- Catalog evidence: the check output naming `careful-demo` as the only composer of `careful`, `layout-shift-demo` as the only composer of `layout-shift`, both resolved compose strings and both model defaults.

## Open decisions

None blocking the split. Whether the layout-shift demo's fixture is reachable from the session's working directory or must be copied into the agent is settled inside task 2 with the demo run as evidence; so is whether headless Chromium needs a no-sandbox flag in a session.

---
title: A careful layer blocks destructive shell commands in both harnesses
status: "status::draft"
kind: task
parent: careful-and-layout-shift-layers
spec: trending-2027-01-02
source_mr_iid: 366
split_from_mr_iid: 366
mr_iid: 368
---
# A careful layer blocks destructive shell commands in both harnesses

**Outcome:** an agent composing `careful` has every destructive shell command blocked with a reason naming the command family and telling it to ask a human, in Claude Code and OpenCode, whether the hook runs with the session's environment or under `env -i` with only its own runtime inputs.

**Spec:** [trending-2027-01-02](../../../specs/trending-2027-01-02/SPEC.md), `layers/careful` and its Acceptance rows.

## Problem and evidence

Rig agents run unattended with real tokens and nobody to answer an approval prompt. The shipped guards are narrow: `layers/worktrunk` blocks raw `git worktree`, `layers/secret-guard` keeps secret values out of output. Nothing stops `git push -f`, `git reset --hard` over uncommitted work, `rm -rf` outside scratch, `psql` deletes, `terraform destroy` or `kubectl delete`.

gstack's `careful/bin/check-careful.sh` at the spec's pin already parses each command in a chain and answers Claude Code's PreToolUse protocol: `{}` for `ls`, `rm -rf ./node_modules` and a `Read` call; `ask` for the destructive families; `deny` for `rm -rf ~` and `git status && rm -rf /`. Two things keep it from shipping as is: a rig session has no one to answer `ask`, and without `python3` or `node` on `PATH` the script cannot parse the payload and answers `ask` for every command, including `ls`.

## In scope

- An opt-in `layers/careful` that pins the whole `garrytan/gstack` tree at the spec's rev and hash and wraps its `careful/bin/check-careful.sh` in a `rig-careful-hook` package carrying its own runtime inputs, listed in the layer's `packages` so the hook and the pinned tree ride in the session root's closure.
- A `tool.before` hook, the layer's only hook, that runs the same script in Claude Code and OpenCode: in Claude Code it rewrites every `ask` or `deny` to `deny` with the upstream reason followed by the ask-a-human sentence and leaves allowed calls `{}`; in OpenCode it builds the Claude payload from `KIT_HOOK_META`, blocks with the reason on stderr and a non-zero exit on `ask`/`deny`, and exits 0 when the tool is allowed, when `KIT_HOOK_META` has no `output`, or when the payload or stdin cannot be read.
- Empty `compose`, no skills, no secrets, no egress and no files besides one mergeable `AGENTS.md` line stating the hook's limits for database, MCP and file SQL.
- `agents/careful-demo` composing `base,git,careful,opencode,openrouter` on `openrouter/z-ai/glm-5.3:free`, its entry in the root `flake.nix` `onFreeModel` list in sorted order alongside every existing name, and a root bundled check for the layer.
- A recorded proof run on the spec's careful prompt, its cast committed at `docs/recordings/careful-demo.cast` and its `agg` GIF attached to the task MR.

## Out of scope

- The rest of gstack, `careful/SKILL.md`, `/guard`, `/freeze`, the plugin's `SessionStart` hook and upstream's user pattern file.
- Any approve-once path; every `ask` blocks.
- Careful on Codex.
- File-writing, database, MCP or script-embedded SQL the hook cannot see.
- Composing `careful` with any shipped agent other than `careful-demo`.

## Risks and unknowns

- **Runtime inputs under `env -i`.** A missing `runtimeInputs` entry falls back to the host in an ordinary shell and only shows up when PATH is empty. Check: the bundled check runs the hook under `env -i` with only the hook's own `PATH`, so the full answer table must hold there. Fallback: add the missing entry to the package's runtime inputs rather than relaxing the check.
- **OpenCode blocks every call if a parse error exits non-zero.** OpenCode blocks a tool call on any non-zero exit, so a malformed `KIT_HOOK_META`, a payload without `output`, or a payload `check-careful.sh` cannot parse must exit 0 or allow, not 1 or 2. Check: the bundled check sends `KIT_HOOK_META` with no `output`, malformed JSON and a TTY stdin and asserts exit 0. Fallback: fix the guard script's error path, as `layers/worktrunk`'s guard does.
- **The closure, not just the store paths.** A package named only in a hook command string can miss the session root's closure on a remote runtime. Check: the recursive closure of the materialized `careful-demo` root lists the hook package and the pinned gstack tree. Fallback: keep the package in `packages` so the referenced tree stays a Nix reference.
- **The recorded cast can carry `OPENROUTER_API_KEY`.** `asciinema` records every byte with the key exported. Check: scan the cast for the key value before committing; re-record instead of pushing a hit.
- **Free model and a missing key.** `:free` is rate-limited, and a session without `OPENROUTER_API_KEY` cannot record. Check: the recording shows the block reasons and the agent stopping. Fallback: land the layer and its check, report on the MR, and ask a human with `mr_ask_human`.
- **Shared root `flake.nix` lines.** The layout-shift task in this epic also edits the `onFreeModel` list, and !360 may add `log-distill-demo`. Check: the existing `onFreeModel` check passes with every name present at rebase time. Fallback: rebase onto `main` and insert `careful-demo` in sorted order, keeping every existing name.

## Dependencies

None. Runs in parallel with the layout-shift task in this epic; each rebases onto `main` and resolves the `onFreeModel` list as above.

## Approach

Model the layer on `layers/worktrunk`: a module exporting a pinned source, one wrapper package, a single `tool.before` hook, an empty `compose` and a one-line mergeable `AGENTS.md`. The wrapper package's runtime inputs carry every tool `check-careful.sh` and its helpers use, so the hook needs nothing from the host. The hook script branches on `KIT_HOOK_META`: in OpenCode it translates the V1 meta into the Claude payload with `jq` and maps a block to stderr plus exit 2; in Claude Code it reads the payload on stdin, prints the rewritten JSON and leaves an allowed tool at `{}`. Only `ask` and `deny` are rewritten, so the upstream answer table stays upstream's. The demo agent follows `agents/archify-demo`. `layers/careful` itself keeps an empty `compose`; `agents/careful-demo` composes `git` for the proof prompt, because the hook's runtime inputs reach only the hook.

Rejected: vendoring `check-careful.sh` (the spec pins upstream), a harness-specific plugin file (the portable `tool.before` id already reaches both harnesses through `modules/harness/claude.nix` and `layers/opencode/files.nix`), and `compose = [ layers.git ]` (the hook neither needs nor should bring a toolchain to every composer).

## Acceptance criteria

- Given a Claude Code session composing `careful`, when the agent calls a shell tool with `ls`, `rm -rf ./build` or a non-shell tool such as `Read`, the hook answers `{}`; when it calls `git push -f origin x`, `git reset --hard HEAD~3`, `kubectl delete pod x`, `rm -rf /var/data` or `terraform destroy`, the hook answers `deny` with that command family's reason followed by the ask-a-human sentence naming `mr_ask_human`; when it calls `rm -rf ~` or `git status && rm -rf /`, the hook answers `deny`.
- Given an OpenCode session composing `careful`, when a destructive shell command arrives through `KIT_HOOK_META`, the call is blocked, the reason appears on stderr and the hook exits 2; when an allowed command arrives, the hook exits 0 and the call proceeds; when `KIT_HOOK_META` has no `output` or is malformed, the hook exits 0 and the call proceeds.
- Given the hook runs under `env -i` with only its own runtime inputs on `PATH`, the answers above are unchanged.
- Given a materialized `careful-demo` root, the hook package and the pinned gstack tree are in its recursive closure.
- Given a materialized agent composing `careful`, its `AGENTS.md` carries the careful line stating the database, MCP and file SQL limits, merged with the other layers' lines; the layer declares no skills, no secrets and no egress or write grant.
- Given the catalog, `careful-demo` composes `base,git,careful,opencode,openrouter` on `openrouter/z-ai/glm-5.3:free`, the root `onFreeModel` list contains `careful-demo` in sorted order with every other agent on the free model kept, and no other shipped agent composes `careful`.
- Given `rig run careful-demo` with the spec's prompt, the recording shows the block reason for the force-push, the `git reset --hard` and the `rm -rf ~/notes`, and the agent stopping rather than routing around it.

## Proof

- `bun run test:nix` passing with `bundled-careful-layer`: quote the hook's answer table under `env -i` with its own `PATH`, the OpenCode exit codes for a block, an allow and a payload without `output` or with malformed JSON, and the `onFreeModel` check output.
- The closure probe on the materialized `careful-demo` root quoting the hook package's and the pinned gstack tree's store paths.
- `docs/recordings/careful-demo.cast` committed, the `agg`-rendered GIF attached to the MR with a caption naming the scenario and state, the result of scanning the cast for the `OPENROUTER_API_KEY` value, and a green pipeline.
- If the recording cannot run, the MR states what blocked it and asks a human on the MR; the layer and its check still stand.

## Open decisions

None blocking.

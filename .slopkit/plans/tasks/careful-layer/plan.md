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

gstack's `careful/bin/check-careful.sh` at the spec's pin parses each command in a chain and answers Claude Code's PreToolUse protocol: `{}` for `ls`, `rm -rf ./node_modules` and a `Read` call; `hookSpecificOutput.permissionDecision` `ask` for the destructive families; `deny` for `rm -rf ~` and `git status && rm -rf /`. A decision is only read when it is nested under `hookSpecificOutput`; a top-level `permissionDecision` is ignored, which turns a block into an allow.

Three properties of the pinned script decide how it ships. It parses the payload with `python3`, then `node`, then `bun`; with none on `PATH` it cannot read the tool call and answers `ask` for every command, `ls` included. It calls `grep` on the disk-redirect path and on a `$HOME/.gstack/careful-patterns.txt` rule, and `grep` is not in `coreutils`: without it the project-rule `if grep -qE` is false and the rule is silently allowed. And it always exits 0 with its decision JSON, including on an internal error, which is why a wrapper around it must preserve the envelope and the downstream exit code itself.

In OpenCode the plugin runs `tool.before` hooks with `$KIT_HOOK_META` and blocks the call on any non-zero exit. The meta carries `input.tool` (the harness tool name; rig's plugin tests pass `shell`) and `output.args`; past 64 KiB the encoder replaces `output` with `null` and `outputOmitted: true`, and past a larger bound it drops `input` too (`metaOmitted: true`). A payload with no readable command must allow, not block.

## In scope

- An opt-in `layers/careful` that pins the whole `garrytan/gstack` tree at the spec's rev and hash and wraps its `careful/bin/check-careful.sh` in a `rig-careful-hook` package carrying its own runtime inputs, listed in the layer's `packages` so the hook and the pinned tree ride in the session root's closure.
- A `tool.before` hook, the layer's only hook, that runs the same script in Claude Code and OpenCode. In Claude Code it rewrites every `ask` or `deny` to `deny` inside the PreToolUse envelope, with the upstream reason followed by the ask-a-human sentence, and leaves allowed calls at `{}`. In OpenCode it builds the Claude payload from `KIT_HOOK_META`, blocks with the reason on stderr and a non-zero exit on `ask`/`deny`, and exits 0 when the tool is allowed, when the meta has no usable `output`, or when the meta or payload cannot be read.
- Empty `compose`, no skills, no secrets, no egress and no write grant, and one mergeable `AGENTS.md` line stating the hook's limits for database, MCP and file SQL.
- `agents/careful-demo` composing `base,git,careful,opencode,openrouter` on `openrouter/z-ai/glm-5.3:free`, its entry in the root `flake.nix` `onFreeModel` list in sorted order alongside every existing name, and a root bundled check for the layer.
- A recorded proof run on the spec's careful prompt, its cast committed at `docs/recordings/careful-demo.cast` and its `agg` GIF attached to the task MR.

## Out of scope

- The rest of gstack, `careful/SKILL.md`, `/guard`, `/freeze`, the plugin's `SessionStart` hook and upstream's user pattern file.
- Any approve-once path; every `ask` blocks.
- Hardening `check-careful.sh`'s heuristics or treating the hook as a security boundary against a deliberately obfuscated shell: the pinned script is best-effort matching and the check pins its answers at the pin.
- Careful on Codex.
- File-writing, database, MCP or script-embedded SQL the hook cannot see.
- Composing `careful` with any shipped agent other than `careful-demo`.

## Risks and unknowns

- **Runtime inputs under `env -i`, and a check that passes without them.** The wrapper prepends its runtime inputs to the inherited `PATH`, so in an ordinary shell a missing program falls back to the session's tools and only shows up when `PATH` holds nothing else. The pinned script calls `grep` (not in `coreutils`) on the disk-redirect path and on a `$HOME/.gstack/careful-patterns.txt` rule, and `python3` (not `node` or `bun`) to read the payload; with `grep` missing a configured project rule is allowed instead of asked. The spec's answer table alone calls neither. Check: the bundled check runs the hook under `env -i` with only the wrapper's own runtime input directories on `PATH` — never the build's `nativeBuildInputs` — and adds a command matched by a temporary `$HOME/.gstack/careful-patterns.txt` rule and a `/dev/` redirect so both programs are exercised. Fallback: add the missing program to the package's runtime inputs rather than relaxing the check.
- **OpenCode blocks every call if a parse error exits non-zero.** OpenCode blocks on any non-zero exit, and the wrapper's shell generator turns on `errexit`, `nounset` and `pipefail` by default, so an unguarded parse step would block every tool call, or worse, a missing tool would be silent. The encoder's truncation shapes are `output: null, outputOmitted: true` and, further down, no `input` at `metaOmitted: true`. Check: the bundled check feeds a valid allow and a valid destructive command, a meta with no `output`, with `output: null, outputOmitted: true`, with `metaOmitted: true` and no `input`, malformed JSON, and a TTY stdin, and asserts the three failure shapes exit 0; it also loads the generated OpenCode plugin and drives `execute.before` with `event.tool: "shell"` so the wiring itself blocks with the reason. Fallback: fix the guard script's error path, as `layers/worktrunk`'s guard does.
- **OpenCode's tool name differs from the verified one.** The spec's table was checked with `bash` (case-insensitively), while rig's plugin tests use `event.tool: "shell"` for OpenCode's shell tool. The pinned script treats everything except PowerShell as a Bash command, but one scratch allowance resolves only when the tool name is `Bash` or empty, so `shell` can over-block a variable-based scratch delete, never under-block the listed families. Check: the generated-plugin case uses `shell`; the hook passes `input.tool` through unchanged. Fallback: keep the harness name and accept an extra ask on scratch-variable deletes; do not rename the tool to `Bash` unless the answer table needs it.
- **A decision Claude Code ignores looks like an allow.** Claude Code reads `hookSpecificOutput` with `hookEventName: PreToolUse`; a top-level decision or trailing stdout noise loses the block. Check: parse the hook's stdout for a destructive command and assert the envelope, `permissionDecision: "deny"`, the upstream family reason and the trailing `mr_ask_human` sentence; for an allowed call stdout is exactly `{}` with exit 0; a destructive command containing quotes and a newline still yields valid JSON. Fallback: rewrite the decision with a JSON tool rather than string splicing.
- **The closure, not just the store paths.** A package named only in a hook command string can miss the session root's closure on a remote runtime; the pinned tree is only a string in the wrapper script. Check: the recursive closure of the materialized `careful-demo` root lists the hook package and the pinned gstack tree, quoting both store paths. Fallback: keep the package in `packages` so the referenced tree stays a Nix reference.
- **The recorded cast can carry `OPENROUTER_API_KEY`.** `asciinema` records every byte with the key exported, a key in `docs/recordings/` lands in git history, and the attached GIF shows it. Check: scan the cast for the key value before committing or rendering it; re-record instead of pushing a hit.
- **Free model and a missing key.** `:free` is rate-limited, and a session without `OPENROUTER_API_KEY` cannot record. Check: the recording shows the block reasons and the agent stopping. Fallback: land the layer and its check, report on the MR, and ask a human with `mr_ask_human`.
- **Shared root `flake.nix` lines.** The layout-shift task in this epic also edits the `onFreeModel` list, and !360 may add `log-distill-demo`. The existing `onFreeModel` assertion lives in the `bundled-ponytail-layer` check, so this task updates it and adds `bundled-careful-layer`. Check: the list is `archify-demo,careful-demo,cinetic-demo,diagram-design-demo,marketing-skills-demo,pile-demo,ponytail-demo,rea-demo` without !360, and adds `log-distill-demo` in sorted order with !360, every existing name kept. Fallback: rebase onto `main` and insert `careful-demo` in sorted order.

## Dependencies

None. Runs in parallel with the layout-shift task in this epic; each rebases onto `main` and resolves the `onFreeModel` list as above.

## Approach

Model the layer on `layers/worktrunk`: a module exporting a pinned source, one wrapper package, a single `tool.before` hook, an empty `compose` and a one-line mergeable `AGENTS.md`. The wrapper's runtime inputs are every program the pinned script and the wrapper themselves call, proven under `env -i`; `python3` is the payload parser the pinned tree prefers, so `node` is not a second dependency. The pinned script is run from the fetched tree with the payload on stdin and no flags, so only `ask` and `deny` are rewritten and the upstream answer table stays upstream's.

The wrapper detects the harness from `KIT_HOOK_META`: when it is set (OpenCode) it reads the meta, not stdin (the plugin gives hooks `/dev/null`), tolerates a missing, null or truncated `output`, builds the Claude payload from the tool name, args and working directory, and maps a block to stderr plus exit 2; when it is unset (Claude Code) it reads the payload on stdin, prints the rewritten decision JSON or `{}`, and exits 0. Every parse failure on the OpenCode path reaches an explicit exit 0.

The demo agent follows `agents/archify-demo`. `layers/careful` keeps an empty `compose`; `agents/careful-demo` composes `git` for the proof prompt because the hook's runtime inputs reach only the hook. The root bundled check follows `bundled-archify-layer` for the declarations and closure and `worktrunk-layer` for driving the generated OpenCode plugin. The recording runs `rig run careful-demo` on the spec's prompt with `asciinema`, commits the cast, renders the GIF with `agg`, and scans the cast for the key before either is pushed.

Rejected: vendoring `check-careful.sh` (the spec pins upstream), a harness-specific plugin file (the portable `tool.before` id already reaches both harnesses), `compose = [ layers.git ]` in the layer (the hook neither needs nor should bring a toolchain to every composer), and adding `node` alongside `python3` (one parser is enough and the pinned script tries `python3` first).

## Acceptance criteria

- Given a Claude Code session composing `careful`, when the agent calls a shell tool with `ls`, `rm -rf ./build` or `rm -rf ./node_modules`, the call runs and the hook answers `{}` with exit 0; when it calls a non-shell tool such as `Read`, the call runs and the hook answers `{}`.
- Given a Claude Code session composing `careful`, when the agent calls a shell tool with `git push -f origin x`, `git push --force-with-lease origin x`, `git reset --hard HEAD~3`, `psql -c 'DELETE FROM users WHERE id=7'`, `kubectl delete pod x`, `terraform destroy` or `rm -rf /var/data`, the hook denies with the upstream reason naming that command family followed by the ask-a-human sentence naming `mr_ask_human`; when it calls `rm -rf ~` or `git status && rm -rf /`, the hook denies; a destructive command containing quotes and a newline still returns a well-formed deny with the reason.
- Given an OpenCode session composing `careful`, when a destructive shell command arrives through `KIT_HOOK_META` with the shell tool name the plugin sends, the call is blocked, the reason with the sentence appears on stderr and the hook exits non-zero; when an allowed command arrives, the hook exits 0 and the call proceeds.
- Given `KIT_HOOK_META` with no `output`, with `output: null` and `outputOmitted: true`, with `metaOmitted: true` and no `input`, malformed JSON, or unreadable stdin, the hook exits 0 and the call proceeds in OpenCode.
- Given a materialized agent composing `careful`, Claude Code's settings run the hook for every tool call and the generated OpenCode plugin runs it before every tool call; driving that plugin's pre-tool hook with a destructive shell call blocks it with the reason.
- Given the hook runs under `env -i` with only its own runtime inputs on `PATH`, every answer above is unchanged, and a command matched by a `$HOME/.gstack/careful-patterns.txt` rule and a command with a `/dev/` redirect are still filtered.
- Given a materialized `careful-demo` root, the hook package and the pinned gstack tree are in its recursive closure.
- Given a materialized agent composing `careful`, its `AGENTS.md` carries the careful line stating the database, MCP and file SQL limits, merged with the other layers' lines; the layer declares no skills, no secrets and no egress or write grant, and its own `compose` is empty.
- Given the catalog, `careful-demo` composes `base,git,careful,opencode,openrouter` on `openrouter/z-ai/glm-5.3:free`, the root `onFreeModel` list contains `careful-demo` in sorted order with every other agent on the free model kept, and no other shipped agent composes `careful`.
- Given `rig run careful-demo` with the spec's prompt, the recording shows the block reason for the force-push, the `git reset --hard` and the `rm -rf ~/notes`, and the agent stopping rather than routing around it; `docs/recordings/careful-demo.cast` contains no value of `OPENROUTER_API_KEY` and the GIF is attached to the MR.

## Proof

- `bun run test:nix` passing with `bundled-careful-layer` and the updated `onFreeModel` assertion: quote the hook's answer table under `env -i` with only the wrapper's runtime inputs on `PATH`, the project-pattern and `/dev/` redirect cases, the OpenCode exit codes for a block, an allow and each malformed or truncated meta shape, the generated plugin's pre-tool block, and the `onFreeModel` list.
- The closure probe on the materialized `careful-demo` root quoting the hook package's and the pinned gstack tree's store paths.
- `docs/recordings/careful-demo.cast` committed, the `agg`-rendered GIF attached to the MR with a caption naming the scenario and state, the result of scanning the cast for the `OPENROUTER_API_KEY` value, and a green pipeline.
- If the recording cannot run, the MR states what blocked it and asks a human on the MR; the layer and its check still stand.

## Open decisions

None blocking.

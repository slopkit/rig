---
title: OpenCode one-shot harness runner
status: "status::draft"
kind: task
parent: trigger-logs-opencode-runner
spec: process-tab-trigger-logs
source_mr_iid: 3
split_from_mr_iid: 3
---
---
title: OpenCode one-shot harness runner
status: "status::draft"
kind: task
epic: trigger-logs-opencode-runner
spec: process-tab-trigger-logs
source_mr_iid: 3
split_from_mr_iid: 3
blocked_by: []
---
# Task: OpenCode one-shot harness runner

Read `.slopkit/specs/process-tab-trigger-logs/SPEC.md` first — it holds the decisions and acceptance. This task is the runner half only; it is independent of the Process-tab work and can land in either order.

## Goal

A Slack `app_mention` on `slack-agent` must reach `opencode run` instead of dying with `no harness.json in /data/sessions/<id>/home — agent stack declares no harness runner`. An OpenCode-stacked agent materializes a run-mode `harness.json` plus a helper, the runner learns one harness-agnostic way to spawn a home-relative helper, and one conversation id keeps one OpenCode session.

## Steps

1. **Probe the pinned CLI in a session root** (`rig shell`) before writing the helper. Nothing here may guess a flag.
   - `opencode run --help` — is there an auto-approve flag? `slack-agent` already sets `disableNativeTools`, which writes an explicit `permission` block (`"*" = "deny"`, layer tools `"allow"`), so layer tools never ask. Pass the flag only if it exists; otherwise rely on the `permission` block and say so in the helper comment.
   - Does `opencode run --session <unknown id>` create the session or reject it? Run one id twice and see whether the second run continues.
   - Does the assistant answer reach stdout?
2. **Helper: `modules/harness/opencode-run.sh`** (new real bash file, read into the generated `files` entry — not a heredoc in `opencode.nix`).
   - Parses `--id`, `--message`, `--data`. Maps the message onto `opencode run` as a positional argument; `--data` has no OpenCode equivalent and is ignored.
   - Prints nothing of its own and exits with OpenCode's code, so `end_turn`/`error` still reflect the run.
   - Continuity: implement mechanism 1, 2, or 3 from the spec, whichever the probe supports — do not carry two at once. Mechanism 2 stores the mapping at `$XDG_STATE_HOME/opencode-run/<conversationId>` (one id per line, written atomically via temp + `mv`); record an id only when `--id` was given; a stale or rejected stored id falls back to a fresh run and rewrites the file; the helper writes only inside the session home.
   - Comment the chosen mechanism, plus the auto-approve decision and any dropped continuity.
3. **`modules/harness/opencode.nix`** — emit `harness.json` `{ "mode": "run", "run": [ "bash", "./harness/opencode/run.sh" ] }` and the helper file, **gated on `models.default != null`**. Materialize writes generated `files` without an exec bit, so the argv names `bash` (present in the session root, `PATH=/bin:/usr/bin` from `bwrapEnterArgs`) and must never rely on `chmod +x`.
4. **`modules/harness/default.nix`** — keep the write order `opencode` → `claude` → `flue` and assert it: it is now load-bearing, because Flue overwrites `harness.json` last so a flue+model stack stays service mode.
5. **`runtime/src/harness-runner.ts`** — add one harness-agnostic rule, no OpenCode switch: a `run[0]` starting with `./` resolves against the session home (`./harness/opencode/run.sh` → `/home/agent/harness/opencode/run.sh`). Bare names (`flue-agent-server`) and absolute paths pass through unchanged. No `/home/agent` literal in Nix, and materialized config stays meaningful outside the guest. The resolved argv must keep `harnessProcessId` returning `harness:opencode` (path match), since that id is what `secretGuard.json` privileges for the real `DEEPSEEK_API_KEY` — do not rename the helper directory.
6. **Tests.**
   - Flake checks (`bun run test:nix`): `slack-agent` and `deepwriter` have `harness.json` with `run == ["bash","./harness/opencode/run.sh"]` plus the helper file; `devops`, `github-skill-demo`, `support`, and the empty materialize have no `harness.json` and no `services.json`; a synthetic flue+deepseek agent gets `.mode == "service"`. Split the `harness-modules` check loops so `deepwriter` is asserted for the new shape.
   - Stub `opencode` earlier on `PATH`: it receives `run` and the message and exits with the stub's code. Continuity with the same stub (prints a session id, appends its argv to a file): first run with `--id A` passes no `--session` and stores the printed id; the second passes `--session <stored>`; a pre-seeded rejected id falls back and rewrites the file; a run with no `--id` stores nothing.
   - Runtime (`bun test runtime/tests`): `./harness/opencode/run.sh` resolves to `/home/agent/harness/opencode/run.sh` while `flue-agent-server` and absolute paths are untouched; `harnessProcessId` returns `harness:opencode`; a fixture home with helper plus `harness.json` makes `runSessionHarness` spawn `bash` + helper + `--message`, and a home without `harness.json` keeps the current skip message.
7. **`docs/superpowers/specs/2026-09-07-flue-session-service-design.md`** — fix the stale sentence claiming OpenCode keeps a `run` harness.json; the OpenCode harness now emits one and shells out to `opencode run`.

## Done when

- `slack-agent` and `deepwriter` materialize the runner and its helper; `devops`, `github-skill-demo`, `support`, and the empty materialize still report `no harness.json`.
- A flue+model stack still materializes service-mode `harness.json`.
- Continuity is proven with the stub `opencode` on `PATH`.
- `bun run test:nix` and `bun test runtime/tests` pass.

## Out of scope

- Giving `support` a model, OpenCode package, or reply tool — its mention keeps failing with the `no harness.json` notice.
- A Claude `harness.json` one-shot runner.
- Reading or resuming an OpenCode session from the CLI or the session page; the mapping stays helper-owned.
- Any hand bump of `runtime/package.json`; the default-branch `set-version` job owns that. Republishing rides the existing `publish-images` job. No layer change is needed — `slack-agent` already stacks `deepseek` and `slack-chat`.

## Notes

- A session home is a copy of the materialize store path, so a session created before the republish keeps the old home and still fails. Use a session created after the new image lands (the documented `?session=<name>` query on the webhook URL).
- Acceptance stops at CI. A live Slack mention is operator work.

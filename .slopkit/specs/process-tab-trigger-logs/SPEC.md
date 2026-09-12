# Process tab trigger logs and OpenCode harness runner

Status: draft (kit::spec). Scope: Slack mention prompts must run OpenCode, and the session Process tab must show trigger and process logs with timestamps and category filters.

## Problem Statement

A Slack `app_mention` upserts a session and queues the rendered prompt. The runner looks for `harness.json` in the session home. Only the Flue harness module writes that file. Slack-agent is an OpenCode stack (`opencode.json`, `slack.send-message`, DeepSeek). The run returns `no harness.json in /data/sessions/<id>/home — agent stack declares no harness runner` and the mention never gets a reply.

Trigger work is also invisible on the session page. Handler stdout/stderr stay on supervisor stderr. Prompt enqueue lines go to `runtimeLog` only. The Process tab already streams process frames that carry `at`, but it does not render timestamps, does not label sources, and has no filter. You cannot tell a webhook handler from harness stdout without opening `kubectl logs`.

## Solution

OpenCode agents emit a one-shot harness runner so `runSessionHarness` can start `opencode run` with the prompt. Flue still owns `harness.json` when the flue layer is on the stack.

The Process tab shows every process-ring line with a timestamp. Each frame has a category (`supervisor`, `harness`, `service`, `trigger`). Chips filter the pane. Category labels appear on a line only when more than one chip is selected. Trigger handler IO and trigger enqueue/fail lines land on the session that the prompt upserted.

## Delivery shape

- Size: medium
- Shape: epic+tasks
- Rationale: Nix harness.json, runtime log categories plus trigger tee, and Process tab UI are three related ships of one session-logs feature.

## User Stories

1. As someone mentioned in Slack, I want slack-agent to run OpenCode on that mention, so that it can reply with `slack.send-message` in the thread.
2. As an operator watching a mention session, I want the Process tab to include trigger handler output and enqueue/fail lines, so that I can see why a mention did or did not run.
3. As an operator reading the Process tab, I want each line timestamped, so that I can match a Slack event to a log line.
4. As an operator, I want to filter Process lines by category, so that I can hide supervisor noise while a trigger runs.
5. As an operator with more than one category selected, I want a category label on each line, so that I can tell trigger output from harness stdout.

## Implementation Decisions

- The OpenCode harness module writes a generated helper under the materialized home (for example `harness/opencode/run`) plus `harness.json` `{ "run": ["<helper>"] }`. `buildHarnessArgv` already appends `--id`, `--message`, and `--data`. The helper maps those onto `opencode run`: prompt as a positional message, `--id` as `--session` when OpenCode can reuse it. Do not teach the TypeScript runner OpenCode flags. Do not add Flue or OpenCode name switches in `harness-runner.ts`.
- Non-interactive mention runs must not block on a permission prompt. The helper passes whatever OpenCode flag auto-approves permissions that the agent did not deny (`--auto` on current OpenCode).
- Harness file writes apply opencode, then claude, then flue. Flue already overwrites `harness.json` when the flue layer is enabled. Keep that order. Flake checks that currently assert `[ ! -e "$agent/harness.json" ]` for non-flue agents must assert the OpenCode shape instead.
- slack-agent already stacks `deepseek` (so `opencode` is on PATH) and `slackChat`. After `harness.json` exists, republish that image. `support` keeps its eyes handler. Its mention prompt without a model or `opencode` package is out of scope.
- Process frames gain `category`. Existing writers set it: session create / nix roots / secrets / fs → `supervisor`; harness spawn stdout/stderr and harness enqueue/ok/fail → `harness`; session services → `service`; webhook match/enqueue/handler IO → `trigger`. Default missing category to `supervisor` so old tests keep passing.
- When a request has prompt triggers, upsert the session first, then run handlers so handler stdout/stderr can append to that session's process ring. Handler-only events with no existing default-named session stay on supervisor stderr. Do not create a session solely to hold handler logs.
- Capture handler stdout and stderr (today they are discarded except a one-line non-zero notice). Timeout and non-zero exit still do not change the 202.
- Process tab renders `at` on each visible line (compact local time is enough). Filter chips are client-side over the streamed backlog. All categories on by default. Show the category label only when the number of selected chips is greater than one. Session tab (ACP transcript) does not change.
- Adding `category` to `/v1/sessions/:id/logs/ws` frames changes the supervisor contract. Bump `runtime/package.json` `version`.

## Testing Decisions

- Test external behavior: materialized files, webhook → session process frames, and HTML/JS that the Process tab ships. Do not assert helper internals line-by-line.
- Nix flake checks: slack-agent (and another non-flue agent such as deepwriter) have `harness.json` whose `run` points at the OpenCode helper. A flue-stacked agent still has service-mode `harness.json`. Empty / package-less materialize without OpenCode on the stack must not pretend to be a Flue service.
- Runtime: a fixture home with the helper plus `harness.json` makes `runSessionHarness` spawn argv that starts with the helper and includes `--message`. A missing `harness.json` still reports the current skip message (agents with no runner).
- Runtime: webhook with a prompt trigger records `trigger` category frames on the upserted session, including handler stdout. Handler timeout/non-zero still returns 202.
- Web: `renderSessionDetailPage` includes timestamp rendering, category chips, and the "label only when more than one selected" rule. Keep the existing creating-session / `#process` hash tests.

## Out of Scope

- Giving `support` a model, OpenCode package, or Slack reply tool.
- Claude `harness.json` one-shot runner.
- MCP server stdout on the Process tab (still ignored).
- Changing webhook auth, kinds, Mustache, or Slack HMAC.
- AG-UI, a third log tab, or server-side log filter query params.
- Auto-pull of an agent on a webhook 404.

## Further Notes

Observed failure: Slack mention against session home `/data/sessions/523d6967-b605-4d46-9816-1edc742885ab/home`. `runSessionHarness` skipped because `harness.json` was absent. Eyes handler can still succeed without a harness. The prompt path cannot.

OpenCode CLI (current): `opencode run [message..]`, `--session` to continue, `--auto` to auto-approve. It does not accept `--message` or `--data`. That is why the helper exists.

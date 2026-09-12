---
title: Process log categories, trigger tee, and filtered Process tab
status: "status::draft"
kind: task
parent: trigger-logs-opencode-runner
spec: process-tab-trigger-logs
source_mr_iid: 3
split_from_mr_iid: 3
---
---
title: Process log categories, trigger tee, and filtered Process tab
status: "status::draft"
kind: task
epic: trigger-logs-opencode-runner
spec: process-tab-trigger-logs
source_mr_iid: 3
split_from_mr_iid: 3
blocked_by: []
---
# Task: Process log categories, trigger tee, and filtered Process tab

Read `.slopkit/specs/process-tab-trigger-logs/SPEC.md` first — it holds the decisions and acceptance. The frame work and the pane ship together because neither is demonstrable alone. This task is independent of the OpenCode runner task and can land in either order.

## Goal

Trigger work must stop being invisible. Every Process frame carries a category; trigger handler IO and the enqueue/reject lines land on the session the webhook targeted; the Process pane shows a timestamp per frame and filters by category, so telling a webhook handler from harness stdout no longer means `kubectl logs`.

Today `spawnHandler` (`runtime/src/triggers/handler.ts`) inherits stdio, so handler output lands on the supervisor's stderr; enqueue and reject lines go to `runtimeLog` only; the pane renders `text` with no `at`, label, or filter.

## Steps

1. **`runtime/src/session-logs.ts`** — `LogFrame` and the append input gain `category?: "supervisor" | "harness" | "service" | "trigger"`. A missing category reads as `supervisor`, so the existing supervisor progress writers (`sessions.ts`, `backends/nix.ts`, `progress.ts`) need no change and old tests keep passing. `handlers/logs-ws.ts` serialises whole frames, so no protocol work beyond the field.
2. **Explicit writers.**
   - harness stdout/stderr → `harness` in `defaultSpawnHarness`.
   - Session service output → `service` in `session-services.ts`.
   - Trigger handler IO, enqueue, and reject → `trigger`.
   - Do not add frames for harness start/exit or webhook match. Keep the existing `runtimeLog` enqueue/reject lines and add the `trigger` frames beside them. ACP (`stream: "session"`) frames stay as they are; categories describe Process frames.
3. **`runtime/src/triggers/handler.ts`** — `spawnHandler` pipes stdout and stderr and takes an optional log sink plus session id, mirroring `defaultSpawnHarness`. Non-zero exit and timeout notices become `trigger` frames as well as the existing `log` line. Timeout and non-zero exit still do not change the 202.
4. **`runtime/src/routes/webhooks.ts`** — move session resolution ahead of handler fan-out: extract the upsert from `upsertAndPrompt` into a resolver that runs once per request, spawn handlers with that session id, then enqueue the prompt against the already-resolved session. Handler frames then land on the target session, including when the prompt path answers 409. A request with no matching prompt trigger resolves no session, creates none, and leaves handler IO on supervisor stderr — do not create a session to hold handler logs.
5. **`runtime/src/web/page.ts`** — one compact local timestamp per appended frame (`at`, hour:minute:second) before the text; one timestamp per frame, not per embedded newline. Four chips (`supervisor`, `harness`, `service`, `trigger`) above the pane, all enabled by default. Filtering is client-side over frames already in the DOM: every rendered frame carries `data-category` and chips toggle visibility; no server-side filter parameter. The category label is present in the DOM for every frame and hidden by CSS unless the pane carries a multi-category class, which the client toggles when more than one chip is selected — keep that rule testable from the static HTML. Keep the existing `stderr` styling, the Session tab, the creating-session notice, and the `#process` hash handling unchanged.
6. **Tests.**
   - Runtime (`bun test runtime/tests`): harness output is `harness`, service output is `service`, a frame with no category reads `supervisor`. Webhook with a prompt trigger and a handler trigger: the session exists before the handler spawns, handler stdout lands as a `trigger` frame with channel `stdout`, enqueue is a `trigger` frame, and timeout / non-zero still answer 202.
   - Web: `renderSessionDetailPage` contains the timestamp span, the four chips, and the client rule that toggles the multi-category class. Keep the existing creating-session and `#process` assertions.

## Done when

- Every Process frame carries a category.
- A webhook with a matching prompt trigger appends `trigger` frames (handler stdout/stderr, enqueue, reject) to the target session and still returns 202, or 409 for a stopped/failed session.
- The Process pane shows a timestamp per frame and four category chips, all enabled, with the label shown only while more than one chip is selected.
- `bun test runtime/tests` and the static-page tests pass.

## Out of scope

- MCP server stdout on the Process tab (still ignored).
- Changing webhook auth, kinds, Mustache rendering, or Slack HMAC.
- AG-UI, a third log tab, or server-side log filtering.

## Notes

- Categories ride on `/v1/sessions/:id/logs/ws` frames, so the supervisor contract changes. The default-branch `set-version` job bumps `runtime/package.json` on merge, which is what recycles running supervisors — do not hand-edit the version here.

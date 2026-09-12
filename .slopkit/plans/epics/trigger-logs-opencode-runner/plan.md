---
title: Trigger logs and the OpenCode one-shot runner
status: "status::draft"
kind: epic
spec: process-tab-trigger-logs
source_mr_iid: 2
split_from_mr_iid: 2
---
# Epic: Trigger logs and the OpenCode one-shot runner

Source spec: `.slopkit/specs/process-tab-trigger-logs/SPEC.md` (merged, spec MR !2). Read it before starting; it holds the decisions, acceptance list, and out-of-scope items.

## Why

A Slack `app_mention` upserts a session and queues the rendered prompt, but `runSessionHarness` needs `harness.json` and only the Flue harness module writes one. `slack-agent` is an OpenCode stack, so the mention dies with `no harness.json in /data/sessions/<id>/home — agent stack declares no harness runner` and never gets a reply.

Trigger work is invisible too. `spawnHandler` inherits stdio, so handler output lands on supervisor stderr; enqueue and reject lines go to `runtimeLog` only. The Process pane renders `text` without `at`, a source label, or a filter, so a handler cannot be told from harness stdout without `kubectl logs`.

## Scope

Two ships, one feature. Both are independent and can land in either order.

1. **`opencode-one-shot-runner`** — the OpenCode harness module emits `harness.json` (run mode) plus `harness/opencode/run.sh`, gated on `models.default != null`; one harness-agnostic runner rule resolves a `./`-prefixed `run[0]` against the session home; the helper maps the prompt onto `opencode run` and keeps one OpenCode session per conversation id (`--id`).
2. **`process-log-categories`** — `LogFrame` gains `category` (`supervisor` default, plus `harness`, `service`, `trigger`); `spawnHandler` pipes and tees its IO; `webhooks.ts` resolves the target session before handler fan-out so `trigger` frames land there; the Process tab renders a timestamp per frame and category chips, with the label shown only when more than one chip is selected.

## Done when

- `slack-agent` and `deepwriter` materialize the OpenCode runner; `devops`, `github-skill-demo`, `support`, and the empty materialize still report `no harness.json`.
- A flue+model stack still materializes service-mode `harness.json` (write order stays `opencode` → `claude` → `flue`).
- Continuity is proven with a stub `opencode` on `PATH`: first run stores the id and omits `--session`, the next run passes it, a rejected stored id falls back and rewrites, and a run with no `--id` stores nothing.
- Every Process frame carries a category; a webhook with a prompt trigger leaves handler stdout, enqueue, and reject as `trigger` frames on the target session and still answers 202 (409 for stopped/failed).
- The Process pane shows a timestamp per frame and four category chips, all enabled.
- `bun run test:nix`, `bun test runtime/tests`, and the static-page tests pass. Acceptance stops at CI; a live Slack mention is operator work.

## Notes

- Never guess OpenCode flags. Verify in a session root (`rig shell`) whether `opencode run --session <unknown id>` creates on first use, whether an auto-approve flag exists, and whether the answer reaches stdout. The spec lists the fallbacks for each answer.
- The resolved argv must keep `harnessProcessId` returning `harness:opencode`, since that id is what the secretGuard layer privileges for real `DEEPSEEK_API_KEY`.
- No hand version bump: the default-branch `set-version` job bumps `runtime/package.json`, which is what recycles running supervisors.
- Republish rides the existing `publish-images` job on the default branch; a session created before the republish keeps its old home.

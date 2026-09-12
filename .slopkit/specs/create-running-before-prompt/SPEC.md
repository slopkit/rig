# Session create is running before the first prompt finishes

Status: draft (kit::task). Scope: `POST /v1/sessions` with `work.prompt` must mark the session `running` as soon as the filesystem and services are up, then queue that prompt the same way webhook triggers do.

## Problem

Agency create includes the first prompt on the create request. The nix backend waits for that whole harness turn before `create()` returns. `SessionStore` only leaves `creating` when `create()` returns. `rig attach` (and shell) refuse anything except `running` / `idle`.

The session window already streams ACP and process logs during that turn, so the agent looks live while attach says `creating`. Observed on `agency-364-4-developer`: status `creating`, ~28k ACP updates, attach denied.

Webhook prompts already boot, settle to `running`, then `void enqueueSessionWork`. Create-with-work does not.

## Solution

After FS prepare, MCP, and session services are up, return the record as `running`. Queue `work.prompt` with `enqueueSessionWork` (fire-and-forget, begin/complete ACP turn inside the job). Do not `await` the first turn inside `backend.create()`.

Pull / clone / service-ready still happen under `creating`. Attach stays refused until boot finishes.

## Testing

Nix backend create with a harness that does not resolve: store status becomes `running`, `getAttachInfo.live` is true, and the queued harness still receives the prompt. Finish the harness and `runCreate` still settles `running`.

## Out of scope

- Allowing attach during pull/clone.
- Changing webhook upsert.
- Firecracker create (no harness wait today).

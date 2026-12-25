---
name: flue
description: "Use when sending work to the Flue agent in this session: post prompts to the warm `flue-agent-server` service instead of starting Flue or running `flue run`."
---

# Flue

Flue runs as a **warm session service**, not once per prompt. The runtime
starts `flue-agent-server` from `services.json` and posts work to it:

```bash
curl -fsS http://127.0.0.1:3583/healthz
curl -fsS -X POST http://127.0.0.1:3583/v1/prompt \
  -H 'content-type: application/json' \
  -d '{"conversationId":"<id>","prompt":"<text>","context":{}}'
```

The reply is `{ ok, stopReason, output, code, updates }`. `output` stays the
assistant text; `updates` is ACP-shaped session chunks (thoughts, tool calls,
assistant text) projected from Flue's conversation stream.

Do not start a second Flue process on a session that already has one running,
and do not run `flue run` — the session service owns the runtime and its
conversation state.

The service loads one agent module from `FLUE_AGENT_MODULE`, an absolute path
the composing layer or agent sets on `services.flue.env`. Agent packages live
under `/lib`; the workspace's own `node_modules` stays in the workdir and is
never on the agent's module path.

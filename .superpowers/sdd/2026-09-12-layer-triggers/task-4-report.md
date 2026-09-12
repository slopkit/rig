# Task 4 Report: Eyes behavior layer and support agent

## Status

Done. Flake check passes (23/23 on x86_64-linux).

## Files

- `layers/slack-mention-reactions/default.nix` — behavior layer; depends on `slack-triggers`; declares `triggers.eyes` (handler `./eyes.ts`); sandbox allows `slack.com`/`*.slack.com`; secretspec `SLACK_BOT_TOKEN`.
- `layers/slack-mention-reactions/flake.nix` — `kitLayers.slack-mention-reactions` + `kitLayerMeta.slack-mention-reactions` (mirrors `layers/gitlab/flake.nix`).
- `layers/slack-mention-reactions/secretspec.toml` — `SLACK_BOT_TOKEN` (required default, optional development). `SLACK_BOT_TOKEN` lives on THIS layer, not on `slack-triggers`.
- `layers/slack-mention-reactions/eyes.ts` — reads stdin JSON; accepts `{ payload: { event: { channel, ts, … } } }` (runtime envelope) or a raw Slack body `{ event: { … } }`; POSTs `https://slack.com/api/reactions.add` with `Bearer ${SLACK_BOT_TOKEN}` and body `{ channel, timestamp, name: "eyes" }`; exits 1 if HTTP not ok or `body.ok !== true`.
- `agents/support/default.nix` — stack `[slack-triggers slack-mention-reactions]`; both layers enabled; `agent.triggers.mention` (provider `slack`, kind `app_mention`, prompt `./prompts/mention.md`).
- `agents/support/flake.nix` — mirrors `agents/devops/flake.nix`: relative `import ../../layers/.../default.nix` for layer modules, `materialize`/`sessionRoot` via `../../modules/agent/lib.nix`, `kitAgent` + `packages.{default,opencode,root}`.
- `agents/support/prompts/mention.md` — brief Mustache prompt from the task brief.
- `flake.nix` (root) — registered `slack-mention-reactions` in `kitLayers`/`kitLayerMeta`; added `agentSupport` + `kitAgents.support`; `kitCatalog` exports the support agent; packages `agents-support`, `agents-support-opencode`, `agents-support-root`, `publish-agents-support`; new `support` check and `support-root` check.

## Engine fix

`modules/agent/lib.nix` `exportTrigger` previously `toString`'d `prompt`/`handler` paths. `toString` on a path inside the flake's git store source drops the store-path string context, so `cp -a "${t.handler}"` in the materialize derivation could not see the file in the sandbox (the git source store path was not in `inputSrcs`/`inputDrvs`). Agent-level prompts worked because they bypass `exportTrigger` and stay as raw path values, which Nix interpolates with context.

Fix: keep `prompt`/`handler` as path values in `exportTrigger`. `materialize.nix` already interpolates them with `${t.handler}`/`${t.prompt}`, which works for both paths and strings and adds the store input. `builtins.toJSON` in `triggersJson` / `triggersCatalogEvalJson` serializes paths to strings (context not needed there). All existing engine trigger checks still pass.

## Check

`checks.x86_64-linux.support` materializes the support agent and asserts:
- `triggers.json` has both `eyes` (handler) and `mention` (prompt) with the expected relative paths and files on disk.
- `trigger-providers.json` has the `slack` provider with `SLACK_SIGNING_SECRET` env (no secret value), route `webhooks/slack`, and `app_mention` kind matching `event.type`.
- `stack.json` includes `slack-triggers` and `slack-mention-reactions`.
- Both layers' secretspec fragments are materialized; `SLACK_BOT_TOKEN` is on `slack-mention-reactions`, NOT on `slack-triggers`.
- The prompt file contains `{{payload.event.channel}}`, `{{payload.event.user}}`, `{{payload.event.text}}`.

`checks.x86_64-linux.support-root` reuses `checkRootEnterable` to confirm the session root has `/bin/bash` and the standard dirs.

## Commits

- `feat: add slack mention eyes layer and support agent`

## Concerns

- The engine `exportTrigger` fix is in `modules/agent/lib.nix` (Task 1-2 territory). It is a strict improvement: paths now flow as paths and are tracked as store inputs; existing checks pass unchanged. Flag for review on its own merits — it unblocks any layer that uses `./handler.ts` style paths (the spec's own example shape).
- No runtime HTTP is added (per task constraints). The supervisor side (HMAC verify, dispatch, handler spawn, Mustache prompt) is a later task.

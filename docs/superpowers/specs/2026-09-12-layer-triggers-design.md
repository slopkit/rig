# Design: layer webhook triggers

**Status:** Accepted
**Date:** 2026-09-12
**Related:** root [`AGENTS.md`](../../../AGENTS.md), [agentfile](./2026-08-30-agentfile-design.md), [flue session service](./2026-09-07-flue-session-service-design.md)

## Problem

Layers can ship skills, MCP, and hooks, but nothing in the agent image says “when this HTTP event arrives, run that prompt.” Forge and chat products already POST webhooks. Authors copy prompt text into CI or a sidecar. The runtime has no typed ingress for that.

## Decision

Triggers are a first-class composition entity.

1. A **trigger provider** layer owns vendor HTTP: auth, event kinds, and route paths.
2. A **behavior layer** or the **agent** declares triggers that subscribe to a provider kind. The action is a Mustache prompt (harness) or a short TypeScript handler (no model).
3. Nix writes the catalog and prompt/handler files. The runtime is vendor-blind: it mounts the declared routes, verifies auth, matches kinds, then runs every matching trigger.
4. Docs for authors live on the product site (`slopkit/rig-website`, `https://rig.slopkit.dev`), not in a `website/` tree in this repo.

## Non-goals

- Embedding GitLab, GitHub, or Slack code in the runtime.
- Requiring the runtime API Bearer token on webhook POSTs.
- Rendering prompts at Nix build time.
- Running handler TypeScript inside the runtime process (`import()` of layer code).
- Auto-pulling an agent on a webhook miss (404 until `rig pull`).

## Ownership

| Piece | Owner |
|--------|--------|
| Auth, kinds, route paths | Trigger **provider** layer (`slack-triggers`, `gitlab-triggers`, `github-triggers`) |
| Prompt text, handler script | Agent `triggers` and/or a behavior layer (`slack-mention-reactions`) |
| Catalog files + prompt/handler copies | Engine materialize |
| HTTP mount, HMAC/token verify, match, dedup, session upsert, Mustache, handler spawn | Runtime |
| Author-facing explanation | `slopkit/rig-website` |

The runtime never switches on a vendor name. A new vendor is a layer that fills the same catalog shape.

## Nix schema

Layer names for triggers and providers: `[a-z0-9][a-z0-9-]*`.

### Provider (on a layer)

```nix
agent.layers.slack-triggers.triggerProvider = {
  id = "slack";
  auth = {
    env = "SLACK_SIGNING_SECRET";
    header = "x-slack-token";           # optional shared-token compare
    hmac = {
      header = "x-slack-signature";
      algorithm = "sha256";            # only sha256 in v1
      prefix = "v0=";
      message = "v0:{{headers.x-slack-request-timestamp}}:{{body}}";
    };
  };
  routes = [{ path = "webhooks/slack"; }];
  kinds = {
    url_verification = {
      match.payload.type = "url_verification";
      respond = {
        contentType = "application/json";
        body = ''{"challenge":"{{payload.challenge}}"}'';
      };
    };
    app_mention = {
      match.payload."event.type" = "app_mention";
      dedup.header = null;
      dedup.payload = "event_id";
    };
  };
};
```

Rules:

- At least one of `auth.header` or `auth.hmac` is required.
- `auth.env` is a secretspec key. The image never contains the value.
- HMAC `message` is Mustache over `headers`, `query`, `payload`, and `body` (raw body string). Default message is `{{body}}` (GitHub).
- `routes[].path` is a suffix under `/v1/agents/:agent/`. Slack chooses one path because Slack apps have one Request URL. GitLab may choose `webhooks/gitlab/:trigger`. That choice is the provider’s, not a runtime rule.
- Two enabled providers that emit the same route path for one agent fail the build.
- `kinds.*.match` is optional. Each listed header (case-insensitive) or JSON path must equal the string or one of the list. No match means that kind does not fire.
- `kinds.*.dedup`: key is `header` if that header is present, else the JSON path. If neither resolves, the event is not treated as a duplicate.
- `kinds.*.respond` (optional): if the kind matches, return that body immediately (200) and do not run prompt/handler triggers for this request. Used for Slack URL verification.

A layer may set `triggerProvider` or `triggers`, or both. Provider layers in this repo do not enable sample prompts.

### Triggers (layer or agent)

```nix
# behavior layer
agent.layers.slack-mention-reactions = {
  depends = [ "slack-triggers" ];
  triggers.eyes = {
    provider = "slack";
    kind = "app_mention";
    handler = ./eyes.ts;
  };
};

# agent
agent.triggers.mention = {
  provider = "slack";
  kind = "app_mention";
  prompt = ./prompts/mention.md;
};
```

Rules:

- Each trigger has `provider` + `kind` naming a provider kind in the composition. Unknown provider or kind fails the build.
- Exactly one of `prompt` (path) or `handler` (path).
- Collection: layers in compose order, then agent triggers. Later entries win on the same trigger name (same rule as skills).
- Prompt/handler files are owned by this field. A `files."triggers/…"` collision fails the build.

### First-party providers

| Layer | `id` | Auth | Example kinds | Default route suffix |
|--------|------|------|---------------|----------------------|
| `slack-triggers` | `slack` | HMAC, `message` as Slack `v0:timestamp:body` | `url_verification`, `app_mention`, `message`, `reaction_added` | `webhooks/slack` |
| `gitlab-triggers` | `gitlab` | token header `x-gitlab-token` | `merge_request`, `push`, `issue`, `note`, `pipeline` (match `x-gitlab-event`) | `webhooks/gitlab/:trigger` |
| `github-triggers` | `github` | HMAC `x-hub-signature-256`, prefix `sha256=`, message `{{body}}` | `pull_request`, `push`, `issues`, `issue_comment` | `webhooks/github/:trigger` |

`gitlab-triggers` / `github-triggers` are separate from the existing `gitlab` / `github` skill+MCP layers. Agents that want both compose both.

GitLab kinds match `X-Gitlab-Event` (for example `Merge Request Hook`). Dedup header `x-gitlab-event-uuid`. GitHub kinds match `X-GitHub-Event`. Dedup header `x-github-delivery`.

## Materialize

Writes:

```
trigger-providers.json
triggers.json
triggers/prompts/<name>.md      # Mustache source, not rendered
triggers/handlers/<name>.ts     # copied handler
```

`lib.eval` exports providers and collected triggers so inspect/tests do not open the derivation.

`trigger-providers.json` has no secret values. `secret.env` is the key name only.

`trigger-providers.json` keys `providers` by provider id, and each `kinds.<kind>.match` is **flat**: a JSON path becomes `payload.<path>`, a header stays its own bare name. `match.headers` / `match.payload` are the Nix input shape only.

```json
{ "providers": { "slack": { "kinds": { "app_mention": {
  "match": { "payload.event.type": "app_mention" } } } } } }
```

`triggers.json` lists `{ name, provider, kind, prompt?, handler? }` with paths relative to the agent root.

`secretspec.toml` is a manifest the secretspec SDK can load — `[project]` with `extends` pointing at `secrets/<layer>.secretspec.toml` — because the runtime loads it to resolve `auth.env` and the handler env.

## HTTP

Webhook routes are **not** behind `bearerGuard`. Auth is the provider secret.

```
POST /v1/agents/:agent/<route>
```

`:agent` is the pulled image name (`support`) or `name:tag`. Query may set session targeting:

| Query | Meaning |
|--------|---------|
| `session` | Session name to reuse or create |
| `workdir` | Persistent workdir name |
| `workdirHost` | Host bind path |
| `workdirClone` | Git URL |
| `workdirRef` | Clone ref |
| `workdirDepth` | Clone depth; `0` fetches the full history, absent leaves the runtime default (`RIG_CLONE_DEPTH`, then 1) |

GitLab/GitHub/Slack keep their native JSON body. Session/workdir ride on the query string so HMAC of the body stays valid.

The `x-kit-session-env` header carries a JSON object of string values. The runtime seeds it into the session `env` at create, and removes it from the header map that handlers and prompt Mustache receive. A caller that holds a per-role PAT sends it there instead of asking the runtime to carry it in the shared environment. A missing, non-object, or non-string-valued header is ignored: the session is created with an empty env and no error. The seeded env reaches the harness and the session services. A `clone` workdir takes its `GITLAB_TOKEN` from the secrets the composed layers declare in the materialized manifest chain, not from this header, so an agent whose workdir is cloned must have a layer declaring `GITLAB_TOKEN`.

### Dispatch

1. Resolve the pulled agent. Missing image → 404.
2. Read `trigger-providers.json` / `triggers.json` from the materialized store path (not from a live session).
3. Match the remaining path to a provider route. `:trigger` in the route selects one trigger name when present.
4. Load `auth.env` via secretspec from the agent manifest (same SDK as session inject). Missing secret → 503.
5. Verify token and/or HMAC. Failure → 401.
6. Parse JSON body when `content-type` is JSON; otherwise `payload` is null and `body` is still the raw string.
7. If a kind with `respond` matches, render `respond.body` with Mustache and return 200. Stop.
8. Dedup: if this agent+kind+key was already accepted, 204.
9. Every remaining matching trigger runs (fan-out). One mention can run `eyes` and enqueue the agent prompt.
10. Return 202 `{ ok: true, session?: name }` unless step 7 already returned.

### Session upsert

Session name, live-vs-dead lookup, and create-when-needed: [trigger session identity](./2026-09-13-trigger-session-identity-design.md). Slack uses workspace + channel, not the agent image name. The session `env` applies at create only; after that the persisted record carries it, and a live session keeps the env it was created with.

Prompt files still render with Mustache (`payload`, `headers`, `query`, `body`) after the session is resolved. Missing paths are empty. Sections (`#` / `^`) are supported. HTML escaping is off. Delivery is `runSessionHarness` / ACP `session/prompt`, queued when a prompt is already in flight. The trigger also merges the webhook `payload` into the session context, so tools read the triggering event from `context.json`. Only a non-empty JSON object contributes; anything else leaves the context untouched.

### Handlers

The runtime spawns `bun <handlerPath>` as a short-lived process. Stdin is JSON `{ headers, query, payload, body }`. Env is `PATH`, `HOME`, `TERM` plus the required secretspec values declared for that agent — a handler does not inherit the runtime environment. cwd is the materialized agent root. Timeout 10s. Non-zero exit is logged and does not fail sibling triggers or change the 202.

A handler without `session` does not create a session (eyes can still react before any session exists). A handler that declares `session` upserts like a prompt trigger so Process logs have a target.

## Secrets

Provider `auth.env` and handler tokens (`SLACK_BOT_TOKEN`) come from the agent’s secretspec, resolved on the runtime host. They are never in `triggers.json`.

Add the webhook signing secret to the provider layer’s secretspec. Bot tokens used by handlers live on the behavior layer that needs them (or the same provider layer if the vendor uses one token for both).

## Examples

### Slack provider

`layers/slack-triggers` as above. Secretspec: `SLACK_SIGNING_SECRET` (required), optional `SLACK_BOT_TOKEN` if a behavior layer needs the API.

### Eyes (behavior)

`layers/slack-mention-reactions/eyes.ts` POSTs `reactions.add` with `name: "eyes"` using `SLACK_BOT_TOKEN`. No model.

### Support agent

```nix
{ layers, ... }:
{
  name = "support";
  compose = [ layers.slack-triggers layers.slack-mention-reactions ];
  triggers.mention = {
    provider = "slack";
    kind = "app_mention";
    prompt = ./prompts/mention.md;
  };
}
```

Slack Request URL:

```
https://<runtime>/v1/agents/support/webhooks/slack
```

One POST is authenticated once. `url_verification` returns the challenge. An `app_mention` runs eyes and queues the Mustache prompt.

The agent flake imports layer modules like `devops` does today (`import ../../layers/...`). It does not import a `lib.triggers.slack` helper. Kinds are data on the provider.

## Website

GitLab project `slopkit/rig-website` (`https://rig.slopkit.dev`).

Add a Triggers page in the existing docs IA (same header/footer as the rest of the site). Link it from the docs nav. Cover:

- Provider layer vs behavior layer vs `agent.triggers`
- Slack mention example (eyes + prompt) and the Request URL
- Query params for session/workdir
- secretspec keys (signing secret, bot token)
- GitLab/GitHub as the same pattern (`gitlab-triggers`, `github-triggers`)
- That the runtime has no vendor switch; a new vendor is a layer

Do not add `website/` or a resources page in `slopkit/rig`.

## Tests

- Engine flake check: fixture agent with a provider + layer trigger + `agent.triggers` materializes `triggers.json` / `trigger-providers.json` and prompt/handler files. Unknown kind fails eval. Duplicate provider routes fail eval.
- Runtime: HMAC GitHub-style and Slack `v0:` message; GitLab token header; match miss → 204; dedup → 204; `respond` 200; missing agent → 404; handler spawn with stdin JSON; prompt Mustache then `runSessionHarness`; queue when prompt in flight; webhook path is not Bearer-gated; `x-kit-session-env` parsed into the created session and absent from the render headers; a malformed value leaves the session env empty instead of failing the request.
- Nix-eval export includes collected triggers.

## Version

New unauthenticated HTTP routes. Bump `runtime/package.json` `version` (runtime recycle).

## Out of scope

- Path-token auth as the primary credential.
- Handlebars helpers beyond Mustache sections.
- Firecracker-specific webhook networking (ingress stays on the runtime).
- Hub UI for trigger URLs.
- Linear/Discord layers in this change (the Slack layer is the template).

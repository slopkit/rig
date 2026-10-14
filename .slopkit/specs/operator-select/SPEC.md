# Add the `operator` image to the runtime Start session picker

Status: draft (kit::spec). Scope: a published `operator` agent must show up in
the runtime homepage's "Start a session" Agent combobox.

## Problem

`render_summary_page` → `start_form` (`runtime-rs/crates/rig-runtime/src/web.rs`)
builds the Agent combobox from `list_start_agents(&state.data_dir)`
(`rig-runtime-core/src/web.rs`), which reads `images WHERE kind = 'agent'` from
`$RIG_DATA_DIR/rigdb.sqlite` and keeps one row per name (a `latest` tag when
present, else newest `pulled_at`). The menu therefore shows exactly the agent
images this runtime has already pulled, and nothing else.

There is no `operator` agent in the repo: `agents/` holds `deepwriter`,
`devops`, `echo`, `github-skill-demo`, `gitlab-only`, `slack-agent`, `support`,
`wito-opencode`. Nothing in `layers/`, `modules/`, or `AGENTS.md` uses the name
either. So "add operator to the select options" is two pieces of work:

1. **Create and publish an `operator` agent image** (new agent under `agents/`,
   or an existing one renamed). Without this the name is not pullable and a
   menu entry would start a session that fails on pull.
2. **Make sure it appears in the picker** once pulled. The menu is
   data-driven, so this is mostly verification — but `latest_pulled_agent_options`
   collapses several rows into one per name, and that dedupe is where an option
   can go missing.

## Solution

### 1. The `operator` agent (new)

`agents/operator/default.nix`, following the `support` / `devops` shape:

```nix
{ lib, layers, ... }:
{
  agent = {
    name = "operator";
    description = "…";
    compose = [ … ];
  };
}
```

The compose list is the open question (below). It must at minimum produce a
session root that can run a harness (`opencode` or `claude` layer plus a model
layer), and it must be `publish = true` (the default). Register it in the root
flake's catalog (the bundled checks in `flake.nix` touch
`catalog.agents.<name>`), and add a check that the catalog entry exists, so a
typo in the directory name fails the build.

Publish: `rig publish --all repo.slopkit.dev` covers every catalog agent except
opted-out ones, so the new agent goes out with the next default-branch publish
once it is in the catalog.

### 2. The picker

- Keep the shape: `value` = image ref, `label` = name, `hint` = `@tag`,
  `initials` for the face, avatar from `card_json` `avatarUrl`; embedded
  `#start-agent-options` keeps `name`, `tag`, `image`, `avatarSrc`. A new option
  must not invent a second shape.
- Pin `latest_pulled_agent_options` with a unit test: name → chosen row, for
  (a) a `latest` tag present, (b) no `latest`, several tags, (c) one tag only.
  That is the rule that decides whether `operator` shows up, so it must not be
  silently changeable.
- No hardcoded agent list in the runtime. A runtime that has not pulled
  `operator` still starts it when the user pastes the ref (`POST /sessions`
  pulls on create).

## Delivery shape

- Size: tiny-to-small.
- Shape: single-task — one `kit::task` MR.
- Rationale: one new agent directory plus the picker test. Publishing rides the
  existing `publish --all` job, so no extra MR. The task does both halves so a
  menu change is never claimed done against an unpublished agent.

## Acceptance

- `rig pull operator@latest repo.slopkit.dev` succeeds on a fresh runtime, and a
  session created from that ref runs.
- With `operator` in `$RIG_DATA_DIR/rigdb.sqlite` (`kind = 'agent'`), the
  homepage Agent combobox lists `operator` with its tag hint and avatar, like
  every other pulled agent.
- `nix flake check` (`bun run test:nix`) passes with the new agent in the
  catalog; the bundled catalog check names `operator`.
- A unit test covers `latest_pulled_agent_options` for the three tag cases.
- Pasting a ref for an unpulled agent still creates (and pulls) the session.

## Open questions

1. **What composes `operator`?** I have no brief for its behaviour. Smallest
   useful default: same stack as `devops` (`base,secret-guard,git,gitlab,github`)
   if it is a repo/forge operator, or `base,secret-guard,shell,unslop,opencode,deepseek`
   if it should be a chat-driven agent like `deepwriter`. Which, and does it get
   triggers the way `support` does?
2. **Is `operator` new, or a rename of an existing agent** (`devops`?) — i.e.
   should the old name stay published?
3. **Which registry/tag** does "operator" mean — `operator@latest` on
   `repo.slopkit.dev`, or a ref some other repo publishes?

## Out of scope

- A backend picker on the Start session form (`create_from_form` hardcodes
  `backend: "nix"`; `firecracker` is not running on the relay).
- Hardcoding any agent name into the runtime's menu.
- `rig session create` changes (the CLI already accepts any readable ref).
- Trigger-created sessions (the webhook path names the session, not the menu).

# Start session picker lists every agent in the registry, pulling on demand

Status: draft (kit::spec). Scope: the runtime homepage's "Start a session"
Agent combobox must offer every agent any configured repository publishes —
not only images this runtime has already pulled — and a session started from
one of those refs must pull it on create.

## Problem

`render_summary_page` → `start_form` (`runtime-rs/crates/rig-runtime/src/web.rs`)
builds the Agent combobox from `list_start_agents(&state.data_dir)`
(`rig-runtime-core/src/web.rs`), which reads `images WHERE kind = 'agent'` from
`$RIG_DATA_DIR/rigdb.sqlite`. The local table is written in exactly one place:
`resolve_image_outputs` in `backends/nix.rs`, after a pull succeeds. So the menu
offers only agents that have already been started once on this host.

Consequences:

- A freshly deployed runtime shows an empty or near-empty Agent field. The
  catalog the repositories publish is not consulted, even though the runtime
  already resolves against it on create.
- `operator` — and every other agent published to `repo.slopkit.dev` — is
  invisible until someone else starts one first.
- An agent is only in the menu if it lives where the runtime's local pull path
  found it; an agent composed from another repository is not listed.

`RepoCatalog` / `RepoCatalogEntry` (`core/card.rs`) already model a repository's
`catalog.json` (`agents`, `layers`, per-entry `name`, `latest`, `description`,
`image`, `avatarUrl`, `versions`), and the runtime already reads user-configured
repositories (`load_user_repositories`) when pulling. The listing side simply
never uses them.

## Solution

Make the picker's source the union of **pulled** (local DB) and **published**
(repository catalogs), and let create pull anything in that union. No hardcoded
agent names.

1. **Fetch repository catalogs.** For each URL in `load_user_repositories()`,
   GET `<repo>/catalog.json` (anonymous HTTPS first — the same preference
   `loadCatalog` already implements for publish; S3 signed as the fallback when
   the repo is `s3://`). Parse into `RepoCatalog`. Cache in memory with a short
   TTL (minutes) so the homepage does not fetch on every request; a failed
   fetch degrades to the local list plus a log line, never a 500.
2. **Merge for the picker.** `list_start_agents` (or a new
   `list_start_agent_options`) returns one row per agent name:
   - a locally pulled agent keeps today's rule (a `latest` tag when present,
     else newest `pulled_at`);
   - an agent that is only in a catalog appears with its `latest` tag, catalog
     `image` ref, `description`, and `avatarUrl`;
   - a pulled row wins over a catalog row of the same name (it is what actually
     starts), but the catalog fills in an avatar/description the DB lacks.
3. **Render.** Keep the option shape: combobox `value` = image ref, `label` =
   name, `hint` = `@tag`, `initials`; embedded `#start-agent-options` keeps
   `name`, `tag`, `image`, `avatarSrc`. Mark a not-yet-pulled option so the UI
   can say "will pull on start" instead of implying it is ready. The combobox
   stays free-text: a pasted ref for an agent in no catalog still works.
4. **Create pulls on demand.** `create_from_form` already posts to
   `POST /sessions`, and `resolve_image_outputs` pulls and records the image.
   Verify (test) that an agent offered only by a catalog reference creates:
   pull → realize → record → session, with the session starting normally. A
   pull failure returns a session in `failed` with the pull error in the
   process log, not a silent hang.
5. **`operator` is just one row.** It is a new agent, not part of this task
   (the human confirmed). Once published, it appears like any other catalog
   entry, with no code change beyond what this task builds.

## Delivery shape

- Size: medium.
- Shape: single-task — one `kit::task` MR.
- Rationale: one data-source change in `rig-runtime-core` (catalog fetch + cache
  + merge) plus its renderer and tests. Splitting fetch from merge would ship a
  half-used fetch MR for no benefit. The task is *not* an epic: it is one
  coherent change to how the picker is populated, provable end to end on one
  runtime.

## Acceptance

- On a runtime that has pulled nothing, the Start session Agent combobox lists
  every agent `repo.slopkit.dev/catalog.json` publishes (name, `@latest` tag,
  avatar), plus any locally pulled agent not in the catalog.
- Starting a session from a catalog-only option pulls the image and creates a
  running session; the option then also appears from the local DB on the next
  load, without duplicating the row.
- A repository that is unreachable does not break the page: the menu falls back
  to the local list and the failure is logged once per TTL.
- `operator@latest` appears in the combobox once published to the configured
  repository, with no runtime code change specific to it.
- Unit tests cover: catalog + DB merge (pulled wins, tag/dedupe rules), TTL
  cache (one fetch per window, refetch after expiry), and catalog-fetch failure
  fallback.
- A pasted ref that is in no catalog still creates a session.
- `bun run test:nix` and the runtime test suite pass; no `VERSION` hand-bump
  (the default-branch pipeline does it).

## Decisions

- **Agents only.** The picker reads `RepoCatalog.agents`. Layers are never
  listed: the form starts sessions, and a layer is not startable.
- **Repository list comes from config.** Use `load_user_repositories()`, the
  same source `registry/pull.rs` already resolves bare refs against. No second
  config source and no hardcoded `repo.slopkit.dev`.
- **Pull at create, not at page load.** Opening the homepage fetches
  `catalog.json` and lists entries; the image is pulled when a session is
  created. The page must never trigger a pull, so a catalog of N agents costs
  one catalog fetch, not N pulls.
- **`operator` needs no code here.** It is a new agent (tracked separately).
  Once published and in a configured repository's `catalog.json`, it appears in
  the picker like every other agent.

## Out of scope

- Creating/publishing the `operator` agent itself (new agent, tracked
  separately; this task only makes it visible).
- A backend picker on the Start session form (`create_from_form` hardcodes
  `backend: "nix"`; `firecracker` is not running on the relay).
- Hardcoding any agent name into the runtime.
- The hub website's browse/publish UX; this is the runtime page only.
- Layers in the picker (agent images only).

## Further notes

- The runtime already resolves a bare `name@latest` against
  `load_user_repositories()` (`registry/pull.rs`), so the listing path and the
  create path can share one repository list — do not add a second config source.
- `record_pulled_image` (`registry/local_images.rs`) is the only writer of the
  local `images` table from the runtime side; keep it that way and derive the
  not-pulled marker from "no row in `images`" rather than a new column.
- `RepoCatalogEntry.image` is the pullable ref; prefer it over rebuilding
  `name@latest` so a repository can point an agent at a different tag.

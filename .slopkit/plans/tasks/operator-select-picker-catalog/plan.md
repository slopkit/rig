---
title: Start session picker lists every agent in configured repository catalogs, pulling on demand
status: "status::draft"
kind: task
spec: operator-select
source_mr_iid: 37
split_from_mr_iid: 37
---
Read `.slopkit/specs/operator-select/SPEC.md` first. It holds the verified cause, the acceptance list, and the decisions. This task is the whole spec as one shippable change: the Start session Agent combobox sources from the union of locally pulled images and configured repository catalogs, and create pulls a catalog-only ref on demand.

## Goal

On a runtime that has pulled nothing, the Start session Agent field lists every agent the configured repositories publish (name, `@latest` tag, avatar, description), alongside any locally pulled agent that is not in a catalog. Choosing a catalog-only entry creates a session: the runtime pulls the image, realizes it, records it, and the session starts normally. A pasted ref that is in no catalog still works. The page never triggers a pull — one catalog fetch lists N agents. `operator` is not special-cased anywhere; it is a row like any other once published.

## What the code does today

Grounding, so nobody re-derives it:

- `render_summary_page` -> `start_form` (`runtime-rs/crates/rig-runtime/src/web.rs`) builds the combobox from `list_start_agents(&state.data_dir)` (`rig-runtime-core/src/web.rs`), which reads `images WHERE kind = 'agent'` from `$RIG_DATA_DIR/rigdb.sqlite`.
- The local `images` table is written in exactly one place: `resolve_image_outputs` in `backends/nix.rs`, after a pull succeeds. On the runtime side `record_pulled_image` (`registry/local_images.rs`) is the only writer — keep it that way.
- `RepoCatalog` / `RepoCatalogEntry` (`core/card.rs`) already model a repository `catalog.json` (`agents`, `layers`, per-entry `name`, `latest`, `description`, `image`, `avatarUrl`, `versions`).
- The runtime already reads user-configured repositories (`load_user_repositories`) when pulling, and `registry/pull.rs` resolves a bare `name@latest` against that same list. Share it; do not add a second config source.
- `loadCatalog` already prefers anonymous HTTPS `catalog.json` over S3 so publish does not wipe foreign home-page entries. Reuse that preference rather than a new fetch path.
- Existing option shape, keep it: combobox `value` = image ref, `label` = name, `hint` = `@tag`, `initials`; the embedded `#start-agent-options` list carries `name`, `tag`, `image`, `avatarSrc`.
- `create_from_form` posts to `POST /sessions` with `backend: "nix"` hardcoded (backend picker is out of scope).

## Steps

1. **Fetch repository catalogs.** For each URL from `load_user_repositories()`, GET `<repo>/catalog.json` (anonymous HTTPS first, S3 signed fallback for an `s3://` repo). Parse into `RepoCatalog`. Cache in memory with a short TTL (minutes) so the homepage does not fetch on every request. A failed fetch degrades to the local list plus one log line per TTL window — never a 500.

2. **Merge for the picker.** `list_start_agents` (or a new `list_start_agent_options`) returns one row per agent name:
   - a locally pulled agent keeps today's rule (a `latest` tag when present, else newest `pulled_at`);
   - a catalog-only agent appears with its `latest` tag, catalog `image` ref, `description`, and `avatarUrl`;
   - a pulled row wins over a catalog row of the same name (it is what actually starts), but the catalog fills in an avatar/description the DB lacks. One row per name, no duplicates.

   Prefer `RepoCatalogEntry.image` over rebuilding `name@latest`, so a repository can point an agent at a different tag.

3. **Render.** Keep the option shape above. Mark a not-yet-pulled option (derive it from "no row in `images`", not a new column) so the UI can say "will pull on start" instead of implying it is ready. The combobox stays free-text: a pasted ref for an agent in no catalog still creates a session.

4. **Create pulls on demand.** `create_from_form` already posts to `POST /sessions` and `resolve_image_outputs` pulls and records. Verify by test that an agent offered only by a catalog reference creates: pull -> realize -> record -> session starts normally. A pull failure returns a session in `failed` with the pull error in the process log, not a silent hang.

5. **`operator` is just one row.** No code here. It is a new agent tracked separately; once published it appears like any other catalog entry.

## Acceptance

- On a runtime that has pulled nothing, the Start session Agent combobox lists every agent `repo.slopkit.dev/catalog.json` publishes (name, `@latest` tag, avatar), plus any locally pulled agent not in the catalog.
- Starting a session from a catalog-only option pulls the image and creates a running session; on the next load the option also appears from the local DB without duplicating the row.
- A repository that is unreachable does not break the page: the menu falls back to the local list and the failure is logged once per TTL.
- `operator@latest` appears in the combobox once published to the configured repository, with no runtime code change specific to it.
- Unit tests cover: catalog + DB merge (pulled wins, tag/dedupe rules), TTL cache (one fetch per window, refetch after expiry), and catalog-fetch failure fallback.
- A pasted ref that is in no catalog still creates a session.
- `bun run test:nix` and the runtime test suite pass; no `VERSION` hand-bump (the default-branch pipeline does it).

## Out of scope

- Creating/publishing the `operator` agent itself (tracked separately).
- A backend picker on the Start session form (`create_from_form` hardcodes `backend: "nix"`).
- Hardcoding any agent name into the runtime.
- The hub website's browse/publish UX.
- Layers in the picker (agent images only).

## Notes

- This is one coherent change to how the picker is populated, not an epic: splitting fetch from merge would ship a half-used fetch MR for no benefit. One MR, provable end to end on one runtime.

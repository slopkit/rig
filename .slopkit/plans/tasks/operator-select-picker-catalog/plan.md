---
title: Start session picker lists every agent in configured repository catalogs, pulling on demand
status: "status::approved"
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

## Where things live (verified)

So the steps below name real symbols, not guesses:

- `rig-cli/src/registry/publish.rs` holds the only catalog loader: `trait CatalogFetch`, `struct S3CatalogFetch`, `async fn fetch_public_text(client, url)`, `fn parse_catalog(repo, raw)`, `fn empty_catalog(repo)`, `fn load_catalog(repo, fetch)`. `rig-core` has **no** catalog loader — nothing under `runtime-rs/` reads `catalog.json` today. The runtime must not depend on `rig-cli`, so the piece it needs moves down.
- `rig-core/src/registry/pull.rs` already has an anonymous-HTTPS helper — `async fn fetch_public_text(client, url)` at pull.rs:219, `None` on 404, error on any other non-2xx — and `object_prefix`/`public_object_url` (`registry/s3.rs`) for repo URL building. That is the shape to promote, not rewrite.
- `rig-core/src/core/http.rs::redirecting_client` is the shared requester; `rig-core/src/core/async_rt.rs::block_on` is how the sync callers drive it.
- `rig-core/src/core/card.rs` defines `RepoCatalog`, `RepoCatalogEntry`, and `ArtifactCard { description, repo, avatar_url, … }`.
- `ListStartAgents` (`rig-runtime-core/src/web.rs`, the function is `pub fn list_start_agents(data_dir: &Path)`) is called from exactly one place: `summary()` (`rig-runtime/src/web.rs`) — the `GET /` handler, a sync `async fn`. `start_form()` (`rig-runtime/src/web.rs`) turns the `&[StartAgentOption]` into the combobox values and the embedded JSON.
- `SessionRegistry::run_create` (`rig-runtime-core/src/sessions.rs`) already fails a create cleanly: a `Backend::create` error goes through `fail_create`, which writes `status = failed` **and** `record.error = Some(message)`. Nothing else has to change for the pull-failure case; the missing piece is only that the failure is invisible on the session page (see step 6).
- `rig-cli/src/registry/card_build.rs::object_prefix` is the object-path rule (`[bucketPrefix/]agents/name@tag`), so a card URL is derivable from a `RepoCatalogEntry.image` ref — `website_url` (`card_build.rs`) already does this for the hub. That gives both descriptions and avatars without a second round trip.
- Web page tests live in `rig-runtime/src/web.rs::tests` (`mod tests` at the bottom); `rig-runtime-core/src/web.rs::tests` holds the `list_start_agents` / avatar / token-store tests.

## Steps

1. **Fetch repository catalogs.** For each URL from `load_user_repositories()`, GET `<repo>/catalog.json` (anonymous HTTPS first, S3 signed fallback for an `s3://` repo). Parse into `RepoCatalog`. Cache in memory with a short TTL (minutes) so the homepage does not fetch on every request. A failed fetch degrades to the local list plus one log line per TTL window — never a 500.

   Where it lives, so the runtime stays a consumer of `rig-core`:

   - **`rig-core/src/registry/catalog.rs`** (new) owns: `load_catalog(repo: &str) -> Result<RepoCatalog, RigError>` — anon HTTPS `public_object_url(repo, "catalog.json")` via `fetch_public_text`, parse, and a 404/empty body yielding `RepoCatalog::default()` (the local list then stands alone); `catalog_url(repo)`; and the `CatalogCache`.
   - **Move `S3CatalogFetch` + the S3-key fallback to `rig-cli`'s caller side.** Do not port the trait into `rig-core`: `rig-core` has no S3 credentials in the runtime and must not gain them. The runtime path is anon HTTPS only; an `s3://` repo that has no public URL degrades to the local list like any unreachable repo. `rig-cli` keeps its authenticated `load_catalog(repo, &S3CatalogFetch { .. })` exactly as it is used by `publish.rs` and `commands/repo.rs` — a small adapter over the same fetch/parse helpers, so the two loaders agree on parse and on error text. Do not rewrite `publish.rs`'s behavior in this MR.
   - **The cache is state, not a global `OnceLock`.** `CatalogCache { entries: Mutex<HashMap<String, CacheEntry>>, ttl: Duration }`, values `{ fetched_at: Instant, agents: Vec<RepoCatalogEntry> }` (repo URL -> agents; layers are dropped). `refresh(&self, repos: &[String]) -> Vec<RepoCatalogEntry>` fetches only repos whose entry is missing or older than the TTL, so the TTL holds after the first page load. Default TTL 5 minutes. A repo whose fetch failed caches an empty agent list with its timestamp, so a dead repo costs one attempt per window, not one per request.
   - **`AppState` gains `catalog: Arc<CatalogCache>`** (`rig-runtime/src/main.rs`), constructed once at startup — 5 minutes of staleness is the decision, not a per-request choice.
   - Blocking inside an async handler: use `rig_core::core::async_rt::block_on` from a sync helper (the pattern already used by `pull_image_with_kind`), or fetch with `reqwest` directly in the handler. Do not hold the `Mutex` guard across the fetch, and do not `await` inside a `std::sync::Mutex` scope.
   - Log line per failing repo per window through `runtime_log` (`rig-core`/`rig-runtime-core` `log.rs`): `catalog fetch failed for <repo>: <err>`. No error surfaces to the page.

2. **Merge for the picker.** `list_start_agents` (or a new `list_start_agent_options(data_dir, catalog_agents: &[RepoCatalogEntry])`) returns one row per agent name:
   - a locally pulled agent keeps today's rule (a `latest` tag when present, else newest `pulled_at`);
   - a catalog-only agent appears with its `latest` tag, catalog `image` ref, `description`, and `avatarUrl`;
   - a pulled row wins over a catalog row of the same name (it is what actually starts), but the catalog fills in an avatar/description the DB lacks. One row per name, no duplicates.

   Prefer `RepoCatalogEntry.image` over rebuilding `name@latest`, so a repository can point an agent at a different tag.

   Concretely: keep the DB read and the `latest`-tag/dedupe rule exactly as they are in `latest_pulled_agent_options` (that rule is what the tests pin), and put the DB rows in a `HashMap<name, AgentRow>` first. Then iterate the catalog rows sorted by name and:
   - a name already in the map only fills `avatar_url` (when the DB row's `card_json` had none) and `description`;
   - an unseen name inserts a row with the catalog's ref/tag/avatar/description and `pulled = false`.
   Sort the merged rows by name (today's sort) and read two more fields from the DB's `card_json`: `description` and `avatarUrl`.
   `StartAgentOption` gains three fields: `description: String`, `pulled: bool`, `row_key: String` (see step 3).

   Name key: a catalog entry and a DB row match on `name` alone, and a `RepoCatalogEntry` with `kind: Layer` is skipped, so a layer is never a picker row.

3. **`StartAgentOption` / `render_summary_page` are no longer pure-DB.** Thread `catalog_agents` (fetched in `summary()` from `AppState.catalog`) into `list_start_agents` and pass the result through `render_summary_page` to `start_form`. Keep the option shape: combobox `value` = image ref, `label` = name, `hint` = `@tag`; `#start-agent-options`/`start_agent_options` entries keep `name`, `tag`, `image`, `avatarSrc` and gain `description`, `pulled`, `rowKey`.

   `rowKey` is `name` plus the avatar spec: the picker script keys "is this agent already pulled" lookups off it, and a catalog row that later gains an avatar must not keep a stale `pulled` verdict.

   **The "will pull on start" marker (all three surfaces, or none — a half-done marker is dead data):**
   - a class on the option row (`agent:not-pulled`, plus `hint = "@<tag> · pulls on first start"`),
   - the same line in `#start-agent-options` so the script can reach it before the option scrolls into view,
   - the script (`vk-combobox` `select` handler + the face renderer, `rig-runtime/src/web.rs`) sets a `pulls on first start` badge/text from `pulled === false`.
   One narrow test per surface keeps it honest (the recorded DOM state is `class="not-pulled"`), so the assertion does not depend on the custom element's shape.

4. **Create pulls on demand.** `create_from_form` already posts to `POST /sessions` and `resolve_image_outputs` pulls and records. Verify by test that an agent offered only by a catalog reference creates: pull -> realize -> record -> session starts normally.

   `images` stays the source of "is it pulled" — derived from "no row in `images`", never a new column and never a cache lookup.

5. **A pull failure is `failed`, not a silent hang. — mostly observation.** The fail path already exists: `Backend::create` -> `resolve_outputs` -> `resolve_image_outputs` -> `pull_image` error -> `NixBackend::create` returns `Err` -> `SessionRegistry::fail_create` sets `status = failed` and `record.error`, and `when_settled`/`run_turn_and_wait` already report that error. So step 5 carries **one** change, and it is the acceptance criterion:
   - materialize an image-backed agent from a repo that answers 404 for its `card.json` (a stub server on a std thread + `TcpListener`, as in the existing runtime tests) and assert `status == failed`, the error text is the pull error, and the create did not hang;
   - surface `record.error` in the session page chrome for a `failed` session (`SessionDetailView` / the detail renderer, `rig-runtime/src/web.rs`), so the operator can see why the pull died, plus a page test that the error text appears when `status == failed` and is absent otherwise.

6. **`operator` is just one row.** No code here. It is a new agent tracked separately; once published it appears like any other catalog entry.

## Files

- `runtime-rs/crates/rig-core/src/registry/catalog.rs` — new: `load_catalog(repo)`, `catalog_url(repo)`, `CatalogCache`, parse helpers.
- `runtime-rs/crates/rig-core/src/registry/mod.rs` — register the module.
- `runtime-rs/crates/rig-core/src/registry/pull.rs` — export the existing `fetch_public_text` to the new module instead of duplicating it.
- `rig-cli/src/registry/publish.rs` — keep `S3CatalogFetch`/`load_catalog` behavior, backed by the shared `rig-core` fetch/parse helpers.
- `runtime-rs/crates/rig-runtime-core/src/web.rs` — `StartAgentOption` fields, `list_start_agents` merge + tests.
- `runtime-rs/crates/rig-runtime/src/main.rs` — `AppState.catalog`.
- `runtime-rs/crates/rig-runtime/src/web.rs` — `summary()` fetch, `start_form()` row/JSON/marker, `select` + face script, `failed`-session error line, tests.

## Acceptance

- On a runtime that has pulled nothing, the Start session Agent combobox lists every agent `repo.slopkit.dev/catalog.json` publishes (name, `@latest` tag, avatar), plus any locally pulled agent not in the catalog.
- Starting a session from a catalog-only option pulls the image and creates a running session; on the next load the option also appears from the local DB without duplicating the row.
- A repository that is unreachable does not break the page: the menu falls back to the local list and the failure is logged once per TTL.
- `operator@latest` appears in the combobox once published to the configured repository, with no runtime code change specific to it.
- Unit tests cover: catalog + DB merge (pulled wins, tag/dedupe rules), TTL cache (one fetch per window, refetch after expiry), and catalog-fetch failure fallback.
- A pasted ref that is in no catalog still creates a session.
- `bun run test:nix` and the runtime test suite pass; no `VERSION` hand-bump (the default-branch pipeline does it).

### Coverage notes (what is not tested, and why)

So nobody reads more into a green run than it earns:

- **The successful pull is covered up to the point nix is needed.**
  `a_catalog_ref_create_realizes_and_records_the_image` (in `backends/nix.rs`) serves a card for
  `operator@latest` from a stub repository, pre-realizes its store path so `copy_from_cache`
  skips `nix copy`, and asserts `resolve_image_outputs` resolves the root and writes the row to
  `images` that the picker reads back. What it cannot cover is the `nix copy` itself and "session
  starts normally" — those need a real published image, bwrap and MCP processes, none of which
  exist in this container. The pull mechanics are pre-existing and unchanged by this task.
- **Everything below was verified without compiling.** The dev container has no C compiler, so
  `ring` and bundled `libsqlite3-sys` cannot link: `cargo test`, `cargo clippy` and
  `bun run test:nix` have not run for this branch. Formatting is pinned-nightly `rustfmt`, and
  each file passes a standalone `rustc --emit=metadata` syntax check. CI's `test` job is the
  first real compile.

## Done when

- Every Acceptance bullet holds, with a test naming the behavior (table below).
- `cargo test --manifest-path runtime-rs/Cargo.toml`, `cargo clippy --manifest-path runtime-rs/Cargo.toml --all-targets -- -D warnings`, and `cargo fmt --manifest-path runtime-rs/Cargo.toml --all -- --check` pass.
- `cargo test --manifest-path rig-cli/Cargo.toml` and `cargo clippy --manifest-path rig-cli/Cargo.toml --all-targets -- -D warnings` pass (the catalog loader moved; `publish.rs` tests still pass unchanged).
- `bun run test:nix` passes.

| Acceptance bullet | Test | Crate |
|---|---|---|
| catalog-only agent appears, merged by name | catalog agent with no DB row -> one option, `pulled == false`, `value == entry.image`, `hint` is `@latest` | `rig-runtime-core` |
| pulled row wins, catalog fills gaps | DB row without `avatarUrl` + catalog row with one -> one option, DB `image`, catalog avatar, `pulled == true` | `rig-runtime-core` |
| one row per name, no duplicates | same name in two repos and the DB -> one option | `rig-runtime-core` |
| layer entries never appear | catalog with an `agents` and a `layers` entry -> only the agent | `rig-runtime-core` |
| `latest` beats newest `pulled_at` | two DB rows for one name -> the `latest` tag, as today | `rig-runtime-core` |
| one fetch per TTL, refetch after expiry | stub server counts requests; `refresh` twice inside the window -> 1 request; past the TTL -> 2 | `rig-core` |
| failure fallback + one log line per window | 500/404 repo -> local rows only, page 200, no second attempt inside the window | `rig-core` + `rig-runtime` |
| page renders the union and the marker | `render_summary_page` with a pulled + a catalog-only option -> the catalog row in both the options JSON and the combobox values, `pulled` false on that row | `rig-runtime` |
| pasted ref still creates | `create_from_form` body with an off-catalog ref still posts a session | `rig-runtime` |
| pull failure is `failed`, not a hang | catalog-only ref whose repo 404s the card -> `status == failed`, error text, bounded settle | `rig-runtime` |
| failed session shows the reason | detail render with `error` set -> the line is present; without it -> absent | `rig-runtime` |

## Risks and decisions

- **`rig-core` cannot depend on `rig-cli`.** The loader has to move down to `rig-core` and the runtime keeps anon HTTPS only. Do not make the runtime an S3 client; a private repo it cannot read degrades to the local list, which is the documented fallback anyway.
- **Sync vs async at the seam.** `list_start_agents` is sync, `summary()` is async, and `block_on` cannot be called from inside a tokio runtime. Fetch in the handler with `reqwest` (or `block_on` from a `tokio::task::spawn_blocking`), then hand plain rows to the sync renderer. Getting this wrong panics the handler.
- **Never fetch inside the page render.** `start_form` must not become the fetch point, or a page with two catalog rows costs two requests. Fetch is once per TTL in `summary()`, at most one request per configured repo.
- **The TTL is a stored timestamp, not a process-global clock.** Tests need to advance it without sleeping (`Instant` is injectable or the entry's timestamp is passed in); a cache keyed on a `OnceLock` cannot be tested and cannot be reset between cases.
- **`failed` is an existing status.** Do not invent a `pull_failed` state; the acceptance is "the session is `failed` with the pull error visible".
- **Page size for testability.** `RenderOptions` (or an explicit `ttl` argument on `list_start_agents`) keeps the marker's DOM state assertable in a `rig-runtime-core` unit test — no browser, no custom-element internals.
- **The renderer's data shape is a runtime-contract change** (`StartAgentOption` gains fields, the embedded JSON gains keys), but it is server-rendered HTML consumed by the served script, not the HTTP API. Still: it changes `rig-runtime`, so the default-branch `set-version` job bumps the shared `VERSION` on merge and recycles the background runtime. Do not hand-bump.
- **Docs-only paths.** This MR touches `runtime-rs/` and `rig-cli/`, which are in `.rig-code-paths`, so the build/publish/deploy jobs run. A plan-only push (this file) is docs-only and skips them.

## Out of scope

- Creating/publishing the `operator` agent itself (tracked separately).
- A backend picker on the Start session form (`create_from_form` hardcodes `backend: "nix"`).
- Hardcoding any agent name into the runtime.
- The hub website's browse/publish UX.
- Layers in the picker (agent images only).
- Authenticated S3 catalog reads from the runtime, and any new runtime config for repositories (`load_user_repositories()` stays the only source).
- Sorting/filtering/pagination in the picker beyond today's name sort.

## Notes

- This is one coherent change to how the picker is populated, not an epic: splitting fetch from merge would ship a half-used fetch MR for no benefit. One MR, provable end to end on one runtime.
- Keep `record_pulled_image` the only writer of `images`.
- If the Developer finds `rig-cli/registry/publish.rs` cannot be re-pointed at `rig-core` without changing publish behavior, the fallback is: leave `rig-cli` alone and have `rig-core` own the anon-HTTPS fetch/parse only. The two loaders then share the parse rules and the error text; note the duplication in the MR description rather than widening this task.

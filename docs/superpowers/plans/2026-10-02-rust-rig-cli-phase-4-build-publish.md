# Rust rig CLI — Phase 4 (Build, Build/Publish, Pull, Add) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Land `rig agent build`, `rig pull`, `rig publish` (single + `--all`), `rig layer add`, `rig repo remove`, and `rig card serve` — the Nix build/materialize path, the S3 binary-cache registry (SigV4), business cards, and the rnix-based flake-input editor.

**Architecture:** `nix/` gains `build` (materialize + `nix build --print-out-paths`) and `cache` (`nix copy` to/from a file binary cache). New `registry/s3.rs` (SigV4 signer over reqwest) and `registry/publish.rs` own the store. `nix/source.rs` gains an rnix-based `declare_flake_input`. `cli/commands/{build,pull,publish,add,repo,card}.rs` render and dispatch. `secrets/` loads S3 creds.

**Tech Stack:** adds `hmac` + `sha2` (already) + `hex` (already) for SigV4, `percent-encoding` (via `url`), `flate2` if needed for flake archives, `axum`/`tiny_http` for `card serve` (or reuse `std::net::TcpListener`).

**Spec:** `docs/superpowers/specs/2026-10-02-rust-rig-cli-design.md` (§4 command surface, §8 packaging, §10 phase 4).

## Global Constraints

- **One crate** `rig-cli/`. Never modify `rig/` or `runtime/`; call `nix`/`git` only as subprocesses.
- **Rust stable, edition 2021. `main` stays synchronous**; `block_on` is the only tokio entry.
- **No OpenSSL.** All TLS is rustls.
- **Nix module data only via `nix eval`; Nix source text only via `nix::source` (rnix).** `declareFlakeInput` must be reimplemented with rnix — do **not** port the TypeScript regex/`indexOf("{")` editing in `rig/src/lib/add-layer.ts`. `push` source detection must use `nix::source::flake_output_kind`.
- **Exact `nix` argv** (from `nix-cache.ts`/`materialize.ts`/`nix-nar.ts`):
  - materialize: `nix --extra-experimental-features nix-command --extra-experimental-features flakes build --no-update-lock-file --no-write-lock-file <installable> -o <root>/.agent`
  - build out-path: `nix --extra-experimental-features "nix-command flakes" build <installable> --print-out-paths --no-link`
  - copy to cache: `nix --extra-experimental-features "nix-command flakes" copy --to file://<cacheDir> <storePath...>`
  - copy from cache: `nix --extra-experimental-features "nix-command flakes" --log-format internal-json -v copy --option require-sigs false --from <substituter> --to local?root=<destStoreRoot> <paths...>`
  - `flakeInstallable(root, attr, system)`: native → `.#<attr>`; cross → `.#cross.<system>.<attr>`.
- **S3 object keys:** `${bucketPrefix}/cache/...`; `objectPrefix = <bucketPrefix/>agents|layers/<name>@<tag>`; card objects `${prefix}/card.json`, `${prefix}`, `${prefix}/avatar.{png,svg}`, `${prefix}/flake.tar.gz`; repo `${bucketPrefix}/catalog.json`, `${bucketPrefix}/index.html`.
- **`loadCatalog` must fetch anonymous HTTPS `catalog.json` before S3.**
- **~~Tag mirroring~~ — superseded:** this plan originally mirrored a non-`latest` tag to `@latest`. The shipped contract is the reverse — a requested tag is authoritative, no publish implies `@latest`, and `--tag latest` moves the moving tag. The `@latest` mirroring in Tasks 4 and 6 (`retarget_card`, `write_card_objects`, `--all` "at `@latest`") is historical. See [`AGENTS.md`](../../../AGENTS.md#registry-addressing) and the [Rust rig CLI spec](../specs/2026-10-02-rust-rig-cli-design.md).
- **Restore on failure:** `rig layer add` restores `flake.nix`/`flake.lock` if `nix flake update` fails.
- **No S3 SDK**: implement SigV4 with `hmac`/`sha2` and `reqwest`; every write sets `acl: public-read` and the TS content type.
- `#![allow(dead_code)]` stays. This plan continues on branch `rig-rust-rewrite` (Phase 2 complete at `d8394fb`). It was removed later; see the note on `2bcead7`.

---

### Task 1: SigV4 S3 client (`registry::s3`)

**Files:** Modify `rig-cli/Cargo.toml` (`hmac = "0.12"`); Create `rig-cli/src/registry/s3.rs`; Modify `rig-cli/src/registry/mod.rs`; Test inline.

**Interfaces:**
- `registry::s3::{split_s3_repo, public_object_url, S3Credentials, S3Client}`.
- `S3Client::new(creds, bucket, region, endpoint) -> Result<Self>`; `async put(key, bytes, content_type)`, `async get(key) -> Option<Vec<u8>>`, `async head(key) -> bool`, `async delete(key)`.
- `split_s3_repo("s3://bucket/prefix") -> { bucket, bucket_prefix, endpoint_hint }` and the virtual-hosted AWS case, ported from `image-ref.ts:157-174`.
- `public_object_url(repo, key)`.

- [ ] **Step 1: Write the failing test** — SigV4 signer against the AWS `GET /` test vector, and `split_s3_repo` cases (`s3://bucket/a/b`, `https://repo.slopkit.dev`).
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** `canonical_request`/`string_to_sign`/signing-key (HMAC-SHA256, `AWS4-HMAC-SHA256`, `x-amz-content-sha256`, `x-amz-date`, session token header) and the four reqwest calls. Endpoint path-style for non-AWS hosts.
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): add SigV4 S3 client`.

---

### Task 2: S3 credentials via secretspec (`secrets::s3`)

**Files:** Modify `rig-cli/Cargo.toml`; Create `rig-cli/src/session/secrets_s3.rs`; Modify `mod.rs`; Test inline.

**Interfaces:**
- `load_s3_credentials(root) -> Result<S3Credentials, RigError>` using the **`secretspec` crate** (`default-features = false, features = ["keyring"]` — env + dotenv are built in, keyring matches the TS provider set):
  - `let mut spec = secretspec::Secrets::load_from(&root.join("secretspec.toml"))?;`
  - `spec.set_profile("default"); spec.set_scope("s3"); spec.with_reason("rig publish NAR to S3");`
  - For each name call `spec.resolve_named(name)`: `Resolved(_)` → value (or `as_path` file read); `Missing { required: true }` for `AWS_ACCESS_KEY_ID`/`AWS_SECRET_ACCESS_KEY` → error; missing optional (`AWS_SESSION_TOKEN`/`AWS_ENDPOINT_URL`) → `None`.
  - Map `AWS_REGION` (fallback `AWS_DEFAULT_REGION`, default `us-east-1`).
- Missing key/secret → `secretspec scope s3 is missing AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY`; load error (`no manifest`, etc.) → `no secretspec.toml here — publish/push needs a rig workspace with S3 credentials (scopes.s3)` (or the mapped provider message).
- The crate owns provider resolution; do **not** read `process.env` or `.env` by hand.

- [ ] **Step 1: Failing tests** — a temp `secretspec.toml` with `[scopes.s3]` + `[providers] env` and env-provided values resolves; missing required → exact error; absent manifest → exact error. (Use the `env://` provider or a temp dotenv so no keyring is touched.)
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** with the crate; do not hand-roll a `.env` parser.
- [ ] **Step 4: Commit** — `feat(rig-cli): load S3 credentials via the secretspec crate`.

---

### Task 3: Nix cache + build wrappers (`nix::cache`, `nix::build`)

**Files:** Create `rig-cli/src/nix/cache.rs`, `rig-cli/src/nix/build.rs`; Modify `nix/mod.rs`; Test inline (argv construction).

**Interfaces:**
- `nix::build::{flake_installable(root, attr, system) -> String, build_out_path(root, installable) -> Result<String>, materialize(root, agent, system) -> Result<MaterializeResult>}` with `MaterializeResult { out_dir, store_path, files, skills, mcp_servers, errors }`.
- `nix::cache::{default_cache_dir, copy_to_cache(cache_dir, store_paths), copy_from_cache(substituter, dest_store_root, store_paths), file_cache_has_store_path(cache_dir, store_path)}`.
- `content_type_for_cache_file(path) -> &'static str` (`text/plain` / `application/x-nix-nar` / `application/octet-stream`).

- [ ] **Step 1: Failing tests** — `flake_installable` native/cross; `copy_to_cache`/`copy_from_cache` argv exactness; `content_type_for_cache_file`.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** by shelling out; `materialize` validates `compose.json`, computes `store_path = realpath(.agent)`, lists files recursively, parses `sandbox.json` only if needed.
- [ ] **Step 4: Commit** — `feat(rig-cli): nix build and binary-cache wrappers`.

---

### Task 4: Card build (`registry::card_build`)

**Files:** Create `rig-cli/src/registry/card_build.rs`; Test inline + a golden card test.

**Interfaces:** `build_layer_card`, `build_agent_card`, `stamp_published_card`, `upsert_catalog_entry`, `empty_catalog` — ported from `card-build.ts`/`card.ts`, using `core::card` types. Do not port a `@latest` retarget step. `build_agent_card` takes the tag it writes. An earlier draft kept `retarget_card` as an unused helper behind the crate-wide `#![allow(dead_code)]`; that helper and the allow were deleted later (see the note on `2bcead7`).

- [ ] **Step 1: Failing tests** — a minimal agent card has the expected fields; the card built for a tag carries that tag in `tag`/`image`/`avatarUrl`/`pullCommand`/`flake.url`.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement**, porting detail aggregation (`detailFromLayer`, `layerRef`) and size fields (`sizeBytes`, `sizeMiB`, `homeSizeBytes`, `systems`).
- [ ] **Step 4: Commit** — `feat(rig-cli): build business cards`.

---

### Task 5: `rig pull`

**Files:** Create `rig-cli/src/registry/pull.rs`; Create `rig-cli/src/cli/commands/pull.rs`; Modify `commands/mod.rs`, `cli/dispatch.rs`; Test `tests/cli_pull.rs`.

**Interfaces:** `registry::pull::{is_image_pull_ref, resolve_image_name, pull_image, realize_pulled_image}` with `PullResult { image, card, store_path, materialize_store_path, cache_url, flake_path }`; command prints `pulled <image> storePath=<p> cache=<c>` or `pulled <image> (no session root) cache=<c>`.

- [ ] **Step 1: Failing test** — `is_image_pull_ref` table; `pull` of an unknown ref exits 1 without a stub.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement**: fetch `card.json` over anonymous HTTPS (`public_object_url`), `apply_host_closure`, `nix::cache::copy_from_cache` into `Paths::data_dir()/store`, `record_pulled_image`, and `layer_flake` prefetch.
- [ ] **Step 4: Commit** — `feat(rig-cli): rig pull`.

---

### Task 6: `rig publish` (single + `--all`) and `rig repo remove`

**Files:** Create `rig-cli/src/registry/publish.rs`; Create `rig-cli/src/cli/commands/publish.rs`, `repo.rs`; Modify `commands/mod.rs`, `dispatch.rs`; Test `tests/cli_publish.rs`.

**Interfaces:** `parse_publish_args`, `publish_image(root, image, opts) -> PublishResult`, `publish_all(root, repo, tags, opts)`, `format_publish_line`, `load_catalog`, `remove_repo_artifact`, `resolve_repo_remove_target`.

- [ ] **Step 1: Failing tests** — `parse_publish_args` errors (`publish --tag requires --all`, `publish requires an image or --all <repo>`); `format_publish_line` exact; `load_catalog` prefers HTTPS.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** the flow: `eval_catalog`/`eval_agent` → publish layers then root/home → `same_published_store` skip → `nix copy` to cache → sync to S3 → sizes via narinfo → `build_agent_card`/`stamp_published_card` → `write_card_objects` → `upsert_catalog_entry` → `write_repo_home`. `write_card_objects` writes only the tag it was handed, never `@latest`. `--all` = layers then agents, writing every requested tag (`--tag`, default `latest`) and treating the first as the primary ref.
- [ ] **Step 4: Commit** — `feat(rig-cli): rig publish and repo remove`.

---

### Task 7: `rig agent build` and `rig layer add`

**Files:** Create `rig-cli/src/cli/commands/build.rs`, `add.rs`; Modify `nix/source.rs` (rnix flake-input editor); Modify `commands/mod.rs`, `dispatch.rs`; Test `tests/cli_build.rs`, `tests/cli_add.rs`.

**Interfaces:**
- `nix::source::declare_flake_input(text, name, url) -> Result<String, RigError>` (rnix: locate the root attrset / `inputs`; reject a duplicate; insert `inputs."<name>".url = "<url>";`).
- `build` command: eval agent, print `build <name>: <compose → > (flake .#agents-<name>)`, materialize, print `  materialized → … → … (files=… skills=… mcp=…) via nix build`, harness checks.
- `add` command: require workspace `flake.nix`, `pull` layer, require `card.flake`, realize + record, `declare_flake_input`, `nix … flake update <name>`, restore on failure, print `added layer <name> → <url>`.

- [ ] **Step 1: Failing tests** — `declare_flake_input` inserts after the root attrset and rejects duplicates (string/comment `{` must not confuse it); `add` on a dir without `flake.nix` exits 1.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement. `add` must not port the TS regex editor** — it calls `nix::source::declare_flake_input`.
- [ ] **Step 4: Commit** — `feat(rig-cli): agent build and layer add`.

---

### Task 8: `rig card serve`

**Files:** Create `rig-cli/src/cli/commands/card.rs`; Modify `commands/mod.rs`, `dispatch.rs`; Test `tests/cli_card.rs`.

**Interfaces:** `generate_local_cards(root, out_dir)` (preview cards from `eval_catalog`, default repo `s3://kit-local/preview`) and a blocking HTTP server on `127.0.0.1:<port>` (default 43191) serving the tree with the TS `/`→`index.html` mapping; prints `card preview → http://127.0.0.1:<port>/`.

- [ ] **Step 1: Failing test** — a request for a generated path returns 200; unknown → 404. (Bind port 0 in tests.)
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** with `std::net::TcpListener` + a tiny HTTP responder (no new dependency), or `tiny_http`.
- [ ] **Step 4: Commit** — `feat(rig-cli): card serve`.

---

### Task 9: Final verification

**Files:** none expected.

- [ ] **Step 1:** `cargo test`, `cargo clippy --all-targets -D warnings`, `cargo fmt --check`.
- [ ] **Step 2:** Manual smoke: `rig agent build <agent>` in a workspace (if `nix` available), `rig pull <ref>`, `rig card serve` (curl it), `rig layer add <ref>`.
- [ ] **Step 3:** Commit only if a check required a change.

---

## Notes for the executor

- Work only inside `rig-cli/`. Read the TS references named per task — they are the contract.
- The command surface is the spec's: `rig agent build`, `rig pull`, `rig publish`, `rig layer add`, `rig repo remove`, `rig card serve`. There is no separate `push` verb (folded into `publish`).
- `nix::source` (rnix) is the only Nix-text editor. Do not reintroduce regex/text editing.
- S3 is SigV4 over reqwest with rustls; no `openssl`.

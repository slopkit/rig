---
mr_iid: 102
---
# A publish module per reason to change

Status: draft (`kit::spec`). Scope: `rig-cli/src/registry/publish.rs` only. Split
the file along the section boundaries it already carries, so a change to how a
layer's source tree is obtained stops sharing a file with a change to how a card
is shaped. No new crate, no behavior change, no rename of anything a CLI user or
a card consumer sees.

## Problem

`rig-cli/src/registry/publish.rs` is 2787 lines, 733 of them tests, and it is
one of the five hottest files in the tree: 30 commits in the last three months.
It holds four unrelated reasons to change, already marked off with `// ---`
banners:

| Lines | Concern | Fed by |
|---|---|---|
| 57–178 | publish line, argument parsing, tag normalization | `cli/commands/publish.rs` |
| 179–363 | repo catalog, remote cards, card objects, repo home | `publish_image`, `rig card` |
| 364–580 | narinfo sizes, pull units, local binary cache → S3 | `publish_layer_image` |
| 581–1122 | layer flake archive: find, prefetch, synthesize, validate, hash | `push_layer`, `publish_layer_image` |
| 1123–1210 | filesystem `rig.toml` registry push | `cli/commands/publish.rs` |
| 1211–1857 | publish orchestration (`publish_image_with_client` alone is 275 lines) | `cli/commands/publish.rs` |
| 1858–2054 | `rig repo remove` | `cli/commands/repo.rs` |
| 2055–2787 | one `mod tests` pot for all of the above | — |

Publishing has five exports — `parse_publish_args`, `format_publish_line`,
`publish_image`, `publish_all`, `push_layer`, with their option/result types —
and `repo remove` has six (`load_catalog`, `remove_repo_artifact`,
`resolve_repo_remove_target`, `s3_client_for_repo`, `S3CatalogFetch`,
`DEFAULT_REPOSITORY`). That is the whole outward surface. Everything inside the two
largest blocks is module-private: no file outside `publish.rs` names
`archive_layer_flake`, `check_layer_imports`, `layer_eval_argv`,
`hash_path_argv`, `validate_layer_flake`, `resolve_layer_source`,
`materialize_layer_source`, `prefetch_locked_layer_input`, `unique_staging`,
`remove_publish_staging`, `sync_binary_cache_to_s3`, `walk_local_closure`,
`card_pull_sizes` or `assign_incremental`. The seam exists; it is just not a file
boundary.

**Why the current shape blocks change.**

- The two largest blocks are the two with no direct tests.
  `archive_layer_flake` (731), `materialize_layer_source` (931),
  `prefetch_locked_layer_input` (846), `resolve_layer_source` (1095) and
  `sync_binary_cache_to_s3` (520) are 540 lines of filesystem, `tar`, `nix` and
  S3 behavior proved only through `push_layer`'s three rejection cases. A reader
  who changes one cannot ask "what does this block promise" — there is no block.
- A tagging change and a nix-fetch change land in the same file, so every
  publish review opens 2787 lines. Reviewers page past the nix prefetch to find
  the card change and vice versa; the recent history is exactly this
  (tag-authority work, card ref shape, `--all` selection) interleaved.
- `publish.rs` is where a copied helper hides. `avatar_file` lived here as well
  as in `card_build.rs` until [!101](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/101),
  and the section banners are the only signal that line 900 and line 1700 are
  different programs.

## Target structure

Three modules in `rig-cli/src/registry/publish/`, plus the one that stays:

| Module | Holds | Public surface |
|---|---|---|
| `publish.rs` (unchanged address) | `parse_publish_args`, `format_publish_line`, tag normalization, `publish_image`, `publish_all`, `BulkPublishSelection`, repo remove | what `cli/commands/publish.rs` and `cli/commands/repo.rs` already import |
| `publish/layer_source.rs` | current 581–1122: `LayerFlakeArchive`, `archive_layer_flake`, `validate_layer_flake`, `check_layer_imports`, `safe_layer_rel`, `layer_eval_argv`, `hash_path_argv`, `resolve_layer_source`, `existing_layer_source`, `prefetch_locked_layer_input`, `materialize_layer_source`, `assert_reconstructable`, `unique_staging`, `remove_publish_staging` | `archive_layer_flake`, `resolve_layer_source`, `validate_layer_flake`, `check_layer_imports` — the four the orchestrator calls |
| `publish/cache_sync.rs` | current 364–580: narinfo walk, `assign_incremental`, `CardPullUnit`/`CardPullSizes`, `sync_binary_cache_to_s3`, `cache_content_type`, `cache_file_overwrites` | whatever `publish_layer_image` and the card sizes need |

The address of every exported name stays `crate::registry::publish::*`, so this
is a `mod` split with `pub use` in the parent, not a rename.

Card writing (179–363) stays where it is until a second caller wants it: it is
one concern today and moving it would be taste, not structure. Repo removal
(1858–2054) also stays.

## Migration order

Each step is its own `kit::refactor` MR, green on its own.

1. **Give the file a directory.** `mkdir rig-cli/src/registry/publish/`, move
   `publish.rs` to `publish/mod.rs`, run the checks. Nothing else. This lands the
   conflict-prone step alone so active publish work rebases once.
2. **Characterize the untested half.** Add tests for `resolve_layer_source`'s
   three outcomes (workspace copy, locked input, synthesized skill-only flake),
   for `archive_layer_flake`'s determinism (same tree → same `narHash`, staging
   removed), and for `sync_binary_cache_to_s3`'s overwrite rule. Assertion of
   current behavior, not of intent.
3. **Extract `layer_source.rs`.** Move the block with its tests; keep every
   exported name reachable through `publish::`; update the two callers in
   `publish/mod.rs` in the same commit.
4. **Extract `cache_sync.rs`.** Same shape, smaller block.
5. **Split the test module** to follow the code, so each module's tests sit
   beside it.

## Risks

- **Error text is a contract here.** `push_layer_rejects_unknown_http_and_non_flake_sources`
  asserts exact strings, and so do the "layer '…' source directory is missing"
  paths. The split must not reword any of them; a step that has to touch one is
  out of scope.
- **Staging is shared state.** `unique_staging` / `remove_publish_staging` are
  used by both the archive and the synthesized layer source, and by `push_layer`.
  They move to `layer_source.rs`; anything else that needs them imports from
  there rather than copying.
- **Determinism must survive the move.** `archive_layer_flake` runs system `tar`
  with `--sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner` and then
  `nix hash path`; `scripts/deploy-gate.sh` does not look at flake archives, but
  a republished layer whose bytes move would still churn the cache. Step 2's
  determinism test is the guard.
- **Rebase cost.** `publish.rs` changed 30 times in three months. Step 1 is
  separate exactly so the move collides once, with an empty diff.
- **`pub use` can hide a cycle.** `layer_source.rs` needs `RigError`,
  `resolve_nix`, `command::run` and `prefetch::*`; if it starts needing
  `publish/mod.rs` internals, the boundary is wrong and the step should stop
  there rather than grow a shared `util` module.

## Non-goals

- No behavior change, no new flag, no card field, no rewrite of
  `publish_image_with_client`'s 275 lines.
- No new crate or package. Every module here builds with the same dependencies
  and ships in the same binary.
- No change to `layer_source`'s decisions: what counts as a layer's source, and
  when a synthesized flake is allowed, are already documented and stay.
- No touching `runtime-rs` or the registry client in `rig_core`.

## Acceptance criteria

- `registry/publish.rs` is gone in favor of `registry/publish/mod.rs` plus at
  most two child modules. Measured in code lines (the file's 733 test lines
  excluded, 2054 today), the two extractions leave `publish/mod.rs` at about
  1295 lines — down from 2054, with the untested 540-line block in a file that
  can be read in one sitting.
- The set of names reachable as `crate::registry::publish::*` is unchanged, in a
  `git grep` inventory taken before and after.
- `resolve_layer_source`, `archive_layer_flake` and `sync_binary_cache_to_s3`
  each have direct tests that fail if their behavior changes.
- No error message, card field, tag rule or CLI flag differs.

## Proof

In the project's own shell (`devenv --secretspec-provider dotenv shell --
<command>`; plain `devenv shell` stops first because the root secretspec profile
has no provider configured), per step:

- `cargo fmt --all -- --check` and `cargo clippy --all-targets -- -D warnings`
  clean for `rig-cli`.
- `cargo test --manifest-path rig-cli/Cargo.toml` green, including the
  integration binaries under `rig-cli/tests/` that drive `rig publish` against a
  stub repo.
- The name inventory in Acceptance criteria compared before and after, and
  `git grep` for each moved `fn` showing only the new module and its callers.
- For step 2: the new tests red on the parent commit when the behavior they
  describe is inverted, so they are characterization and not decoration.

## Prior art in this repo

The same shape has landed twice: `runtime-rs/crates/rig-runtime/src/web.rs` was
split into `web/mod.rs` + `page_*` + `script_*` + `shell.rs` (commit `7c0d081`),
and the shared chrome became `rig_core::core::html`. The lesson from both: move
with the addresses unchanged, one block per MR, tests beside the code.

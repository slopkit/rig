# Nix binary cache for session images

Date: 2026-09-02  
Status: accepted (implementing)

## Problem

A published agent was one fat NAR of a composed session root (closure copied
into `$out/nix/store`). Two agents that share `git` still uploaded, downloaded,
and unpacked glibc and git twice. Layer NARs were source trees and were not
what a session executed.

## Decision

The registry payload is a **Nix binary cache**. Cards stay human-facing. Pull
is `nix copy`.

1. **Session root is a normal store path** — `buildEnv` of the given
   `packages`. Agent roots add bash/coreutils/bwrap/util-linux. Layer roots
   are that layer’s `packages` only. A package-less layer is not a bwrap
   root; it still merges into agent roots via the composition. Do not copy the
   closure into `$out`. `/bin/bash` is a store symlink when bash is in
   `packages`.
2. **Publish** runs `nix copy --to file://…` for each layer that has
   packages, the agent root, and the materialize derivation, then uploads
   that cache dir to `$repo/cache/` (`nix-cache-info`, `*.narinfo`,
   `nar/*.nar.xz`). Existing objects are skipped. Same store path ⇒ one
   object. Package-less layers publish a card only. (A skip that keeps a
   half-written cache alive is fixed in 7490c12. See As built.)
3. **Card** (`card.json`) carries `storePath` when the image is a session
   root, optional `materializeStorePath`, and `cacheUrl`. The HTML card
   does not list store paths or a path table.
4. **Pull / runtime** runs
   `nix copy --from $cacheUrl --to local?root=$RIG_DATA_DIR/store --option require-sigs false $storePath`.
   The shared store is `$RIG_DATA_DIR/store/nix/store`. bwrap binds that
   directory to `/nix/store` and the agent root path to `/`.
5. **No old-image fallback.** Agent cards without `storePath` fail.
   Republish. Layer cards may omit `storePath` when the layer has no
   packages.

Layers remain the unit you push and name. Store paths are the dedup grain
under the cache protocol. `git` and `shell` both reference the same glibc
path; the cache stores it once.

Signing is off for this cut (`require-sigs = false`). Add a cache key later.

## Non-goals

- Stock `narinfo` signing / `nix copy --to s3://` in this cut (file cache +
  existing public-read upload).
- GC of `/data/store` (add roots later).
- Replacing flake pull/locks for *compose* — this is the runtime image path.

## As built (7490c12)

The publish cache repairs itself after a lost NAR
([`runtime-rs/crates/rig-core/src/nix/cache.rs`](../../../runtime-rs/crates/rig-core/src/nix/cache.rs)).

`copy_to_cache` skips `nix copy` when every requested path is already in the local cache
(`$RIG_NIX_CACHE_DIR`, else `$XDG_CACHE_HOME/rig/nix-cache`), and that check does cover a
missing NAR. The gap was a dangling narinfo for a *reference*: the closure check fails, so
we call `nix copy`, but `nix copy --to` reads the present narinfo, decides the path is
already there, and never walks into the dependency. The broken narinfo then goes to
`$repo/cache/` with the rest of the directory and every later publish skips it again.

`copy_to_cache` now prunes before copying. `prune_dangling_hash` reads each requested
path's `References:` and recurses (memoized on a `BTreeSet`, so a shared dependency is
visited once), then deletes any narinfo whose `URL:` file, `nar/*.nar.xz`, does not exist.
It uses the same 32-character hash prefix as the narinfo name that `file_cache_has_hash`
already walks, so the two agree on what "in the cache" means. The following `nix copy`
rewrites the pruned entries from the local store, and the upload carries the repaired
narinfo plus its NAR.

`copy_from_cache` is unchanged. Two unit tests cover the prune:
`prune_drops_dangling_narinfo_and_keeps_complete` and
`prune_walks_references_to_a_dangling_dependency` (a complete root narinfo survives while
its dangling dependency's goes).

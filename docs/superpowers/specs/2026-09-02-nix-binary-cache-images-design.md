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
   object. Package-less layers publish a card only.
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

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

1. **Session root is a normal store path** — `buildEnv` of that agent’s or
   layer’s `packages` (plus bash/coreutils/bwrap/util-linux). Do not copy the
   closure into `$out`. `/bin/bash` is a store symlink.
2. **Publish** runs `nix copy --to file://…` for the layer root, the agent
   root, and the materialize derivation, then uploads that cache dir to
   `$repo/cache/` (`nix-cache-info`, `*.narinfo`, `nar/*.nar.xz`). Existing
   objects are skipped. Same store path ⇒ one object.
3. **Card** (`card.json`) carries `storePath`, optional `materializeStorePath`,
   and `cacheUrl`. The HTML card does not list store paths or a path table.
4. **Pull / runtime** runs
   `nix copy --from $cacheUrl --to local?root=$RIG_DATA_DIR/store --option require-sigs false $storePath`.
   The shared store is `$RIG_DATA_DIR/store/nix/store`. bwrap binds that
   directory to `/nix/store` and the agent root path to `/`.
5. **No old-image fallback.** Cards without `storePath` fail. Republish.

Layers remain the unit you push and name. Store paths are the dedup grain
under the cache protocol. `git` and `shell` both reference the same glibc
path; the cache stores it once.

Signing is off for this cut (`require-sigs = false`). Add a cache key later.

## Non-goals

- Stock `narinfo` signing / `nix copy --to s3://` in this cut (file cache +
  existing public-read upload).
- GC of `/data/store` (add roots later).
- Replacing flake pull/locks for *compose* — this is the runtime image path.

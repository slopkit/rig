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
   `packages`. Every `/bin` entry is also mirrored under `/usr/bin` with a
   relative link, so the FHS interpreter paths scripts hardcode
   (`#!/usr/bin/env bash`, `#!/usr/bin/python3`) resolve inside a session.
2. **Publish** runs `nix copy --to file://…` for each layer that has
   packages, the agent root, and the materialize derivation, then uploads
   that cache dir to `$repo/cache/` (`nix-cache-info`, `*.narinfo`,
   `nar/*.nar.xz`). NARs are skipped when the object is already there;
   `*.narinfo` and `nix-cache-info` are re-uploaded on every publish that
   syncs, so a stale narinfo cannot outlive the repair (7490c12 fixes the
   local cache, 1147ac05 the upload. See As built.) Same store path ⇒ one
   object. Package-less layers publish a card only.
3. **Card** (`card.json`) carries `storePath` when the image is a session
   root, optional `materializeStorePath`, and `cacheUrl`. The HTML card
   does not list store paths or a path table.
4. **Pull / runtime** runs
   `nix copy --from $cacheUrl --to local?root=$RIG_DATA_DIR/store --option require-sigs false $storePath`.
   The shared store is `$RIG_DATA_DIR/store/nix/store`; the agent root path
   arrives as `/`. A session whose store dirs were prepared gets that store as
   the lower layer of a writable `/nix/store` overlay instead of a read-only
   bind (27c12d7, see As built). The store dir of a session that could not
   prepare the overlay is still bound read-only.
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

## As built (1147ac05)

Upload replaces metadata even when the key exists
([`rig-cli/src/registry/publish.rs`](../../../rig-cli/src/registry/publish.rs)).

`sync_binary_cache_to_s3` walks the local cache dir and skipped every file whose key was
already present remotely. A remote narinfo whose `URL:` NAR never landed (an earlier zstd
upload, say) therefore stayed stale forever, and a pull that reached it could not realize
the path. The prune in 7490c12 cannot repair that alone: it deletes the narinfo locally so
the next `nix copy` rewrites it, and the upload then skipped the very key that needed
replacing. Together the two make the remote cache self-heal.

`cache_file_overwrites(rel)` is true for `*.narinfo` and `nix-cache-info`, and the loop's
HEAD probe now runs only for the files it rejects. Metadata is PUT on every publish;
`nar/*.nar.xz` still skips when present, so content objects keep their dedup. Keys and
content types are unchanged (`<cache_object_prefix(repo)>/<rel>`, `text/plain` for the two
metadata names).

One bound: both publish paths return early when `same_published_store` matches the tag's
remote card, before any cache sync, so this repairs on a publish that syncs, not on an
unchanged republish.

`cache_metadata_is_always_overwritten` covers the predicate (narinfo and nix-cache-info
overwrite; `.nar.xz` and `.nar.zst` skip).

## As built (27c12d7)

A session gets a writable `/nix/store` so project tooling can build
([`rig-runtime-core/src/bwrap.rs`](../../../runtime-rs/crates/rig-runtime-core/src/bwrap.rs),
[`rig-runtime-core/src/session_fs.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_fs.rs)).

The read-only bind above is now the fallback. `SessionFs::nix_store_mount()` returns `None`
unless the session has all three of `nix_upper`, `nix_work` and `nix_state`, so a session
whose store dirs could not be created keeps the old mount.

- `prepare_session_fs` creates `$RIG_DATA_DIR/sessions/<id>/nix/{upper,work,state}`, so the
  overlay travels with the session directory and a restart finds it in place.
- bwrap emits `--overlay-src <lower>` and `--overlay <upper> <work> /nix/store` instead of
  `--ro-bind`. The lower layer is `nix_store_source(root_store_path)`, the store that holds
  the session root, so a path already realized there resolves without a copy-up.
- Store state is per session. bwrap emits `--dir /nix/var/nix` and `--bind <state>
  /nix/var/nix`, and `prepare_session_fs` seeds the session's `state/db` from the shared
  store's `var/nix/db` when it does not exist yet, so the session's Nix knows the paths the
  shared store already holds and no two sessions write one DB. That `--dir` needs a
  writable `/nix` parent (b4956c5, see As built).
- `ensure_store_nix` puts `nix` on `PATH`. When the runtime's own `nix` store path is
  missing from the session store, it copies it there with
  `nix copy --to local?root=<store parent>` and returns its `bin` dir, which bwrap appends
  to `PATH` (`/bin:/usr/bin:<dir>`). A nix-portable runtime, or a failed copy, returns
  `None`: the overlay still mounts and the session simply has no `nix` command.

The shared store keeps the dedup role from the decision above. A build inside a session
writes to that session's upper layer, so it adds no path to the shared store and none to
another session.

## As built (b4956c5)

The overlay branch mounts `/nix` as a tmpfs instead of creating it with `--dir`, so the
overlay mount point and the state dir have a writable parent
([`rig-runtime-core/src/bwrap.rs`](../../../runtime-rs/crates/rig-runtime-core/src/bwrap.rs)).

The session root arrives as `--ro-bind <root> /` and already carries `/nix/store` as a
read-only directory. `--dir /nix` creates that directory inside the read-only root, so
`/nix` itself stayed read-only and the next `--dir /nix/var/nix` failed:

    bwrap: Can't mkdir parents for /nix/var/nix: Read-only file system

Every session with a service then failed to start with `service '<name>' exited with code
1`, create left no filesystem, and chat could not run. The gawk Flue agent was the case
that surfaced it. bwrap 0.8 failed earlier, at `--overlay-src`; the relay image ships
bubblewrap 0.11, which reaches the EROFS.

- The overlay branch emits `--dir /dev`, `--dir /proc`, `--tmpfs /nix`, then
  `--overlay-src <lower>` and `--overlay <upper> <work> /nix/store`, then
  `--dir /nix/var/nix` and `--bind <state> /nix/var/nix`. The overlay still supplies the
  store, the bind still supplies the state, and only the parent changed.
- The fallback branch (`nix_store: None`) is unchanged: it still emits `--dir` for `/nix`
  and `/nix/store` and ro-binds the shared store there.
- `writable_store_overlay_needs_a_writable_nix_parent` asserts `--tmpfs /nix` is present,
  `--dir /nix` is absent, and the overlay and state argv sequences appear in order.

## As built (60e179e)

The cache sync uploads the closure a publish copied, not the whole local cache
([`rig-cli/src/registry/publish.rs`](../../../rig-cli/src/registry/publish.rs)).

`sync_binary_cache_to_s3` walked the whole local `file://` cache dir. That dir keeps
every image ever built on the machine, so publishing one agent re-PUT thousands of
narinfos belonging to images it never touched, and every `.narinfo` / `nix-cache-info`
was PUT unconditionally on each call. A `rig publish --all` synced the same closure
again for each layer and for every agent composing it, because a layer publish and the
agent publish each walked the dir: 2k-18k small uploads per publish, which truncated the
4 MB CI job log.

- `sync_binary_cache_to_s3` now takes the store paths the caller just copied and uploads
  that closure only: each `<hash>.narinfo`, the `URL:` NAR beside it, and `nix-cache-info`.
  A narinfo whose NAR is missing locally is left out — a narinfo with no NAR behind it is
  the dangling entry a pull cannot realize.
- Metadata is compared instead of trusted. A narinfo or `nix-cache-info` is PUT when the
  remote object is missing or its size differs, and skipped when it matches, so the
  stale-narinfo repair from 1147ac05 still happens on the publish that owns the path, and
  an unchanged republish uploads nothing. `NarinfoEntry` now carries `url` (the old reader
  only kept sizes), and `S3Client::head_size` answers a HEAD's `Content-Length`; it reports
  `u64::MAX` when a server omits the header, so an unknown size never compares equal to a
  local one. `head` is now `head_size().is_some()`.
- `SyncedCache` records the keys one `rig publish` run has ensured, with the local size it
  saw. The run publishes layers first and the agents that compose them next, so a layer
  closure is probed once instead of once per agent. A file rewritten mid-run (a repair)
  changes size and is probed again.
- `closure_cache_files` is covered by `sync_covers_the_closure_not_the_whole_cache` (a
  second image's narinfo in the same dir stays untouched), and `relative_cache_path` by
  `a_narinfo_url_must_stay_inside_the_cache`; `a_narinfo_without_its_nar_is_not_published`
  and `synced_cache_skips_a_key_until_its_size_changes` cover the two skips.
  `sync_uploads_the_closure_once_and_replaces_only_what_differs` runs the sync against a
  stub S3 on a local port: the first publish writes 5 objects, the run's own bookkeeping
  answers a second unit with 0 uploads, a fresh run against the same remote uploads
  nothing, a longer repaired narinfo is replaced, and a NAR deleted from the remote comes
  back without a narinfo PUT.
- The `uploaded` figure in a `published …` line now counts the files this image actually
  added, so it drops to the real work instead of tracking the size of the local cache.

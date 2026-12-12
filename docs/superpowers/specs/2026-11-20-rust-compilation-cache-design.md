# Rust compilation cache (mr boxington)

Status: implemented. Design note for the CI change that compiles `rig-cli` and
`runtime-rs` through [mr boxington](https://mr-boxington.jdx.dev/) (`mbx`).

## Problem

Every pipeline recompiled the dependency graph of both Rust workspaces. The
persistent `$HOME/.cache/rig-cargo` target directories only help when the same
runner handles the next job with the same target, profile and `RUSTFLAGS`. A
different runner, a new triple, `cargo clippy` next to `cargo test`, or the
release profile starts from zero, and the runner tag `nix` is a pool.

## Tool

`mbx` is a compiler-level cache for Cargo. Cargo still plans the build; `mbx`
keys each rustc (and build-script C/C++) invocation on its inputs and restores
matching outputs from a content-addressed store, locally or from a remote. It
has a first-class remote-cache client and knows the GitLab CI write policy, so a
merge request cannot publish.

Alternatives considered:

- `sccache` with a remote backend: same shape, but no Cargo-level scheduling, no
  dep-info prediction, and no built-in write policy.
- Nix-level caching of the build: the shells are already Nix-evaluated, but the
  compilations happen inside them, so Nix never sees the crates.

## Cache server

The server is the reference implementation,
[`jdx/mr-boxington-cache`](https://github.com/jdx/mr-boxington-cache), deployed
on omega next to the CI runner. A bucket was rejected: the runner is on the same
host as the server, so the objects never need to leave it, and Cloudflare (the
proxy in front of `slopkit.dev`) caps request bodies at 100 MB.

| Thing | Value |
|---|---|
| Service | `mbx-cache`, declared in `nix-configs` `kubenix/services/mbx-cache.nix` |
| URL | `https://mbx-cache.techtailors.net` (Traefik ingress, cert-manager DNS-01) |
| Image | `ghcr.io/jdx/mbx-cache@sha256:50802fd9…` (pinned by digest; upstream tags are `main` and per-commit) |
| Blobs | filesystem, PVC `mbx-cache-data-fast` on `fast-disposable` (SSD), 100 GiB |
| Metadata | PostgreSQL through `db-operator`, secret `mbx-cache-db` |
| Tokens | `MBX_CACHE_TOKENS_JSON` in the `mbx-cache-tokens` secret from `nix-secrets/omega/mbx-cache.yaml` |
| Namespaces | `slopkit/rig`, `slopkit/cram` |
| Backup | none — the namespace's own `mbx-cache` Schedule takes it out of k8up's automatic daily backup |

Three tokens are granted: a read-only one for `slopkit/*`, and a read-write one per
project (`slopkit/rig`, `slopkit/cram`). CI receives the read token as a masked,
unprotected `slopkit` group variable (`MBX_CACHE_TOKEN`) so merge-request
pipelines can restore outputs, and a project's write token as a masked,
**protected** variable (`MBX_CACHE_WRITE_TOKEN`) so only a protected-branch
pipeline publishes. The server also enforces the split: a read token cannot write
even outside `mbx`.

## Where CI uses it

`.gitlab-ci.yml` carries two hidden jobs:

- `.mbx-install` puts `$HOME/.local/bin` on `PATH` and runs
  `scripts/install-mbx.sh`, which installs the pinned static-musl release once
  per runner home and verifies its SHA-256.
- `.mbx` extends it with `MBX_REMOTE_URL`, `MBX_REMOTE_NAMESPACE` and the token
  that the pipeline holds, and prints one line when it holds neither. It also
  raises `MBX_HTTP_TIMEOUT` and `MBX_HTTP_WRITE_STALL_BUDGET` to 120 s: the
  default 30 s attempt timeout aborted 62 MB blob uploads the server would have
  finished, and one abort spent the whole default stall budget, so the rest of
  the job's uploads skipped the remote. Both move together so a cache that is
  down still costs about one timeout.

`.mbx` also sets `CARGO_TARGET_DIR=$CI_PROJECT_DIR/target-ci`. The shell runner
runs several jobs at once, and the old shared `$HOME/.cache/rig-cargo` target
made them wait on cargo's build-directory lock: a `test` job sat at 0 hits and
0 misses for 15 minutes behind other pipelines' `cargo check`. The checkout is
per runner slot and GitLab cleans it before each job, so the directory starts
empty and the compiler outputs come from the cache. `CARGO_HOME` stays shared.

Jobs that compile Rust reference `.mbx`: `test` (`mbx clippy`, `mbx test`), the
release build (`build-linux-*`, `build-cli-darwin-*`), and the MR artifacts
(`rig-cli-mr-artifact`, `rig-runtime-mr-artifact`).

`scripts/build-rig-musl.sh` and `scripts/build-runtime-musl.sh` use `mbx build`
when `mbx` is on `PATH` and plain `cargo build` otherwise, so a developer or a
release script without `mbx` still works.

## Byte reproducibility

The deploy gate keys the runtime image on its bytes, so a cache must not change
them.

- `MBX_SHARE_OUT_DIR=0` in the release scripts. With sharing on, `mbx` hands
  rustc an `OUT_DIR` under its cache directory, and a crate that embeds that
  path would make the shipped bytes depend on where the cache lives. Cargo's own
  `OUT_DIR` sits under `CARGO_TARGET_DIR`, which the scripts already remap.
- Native links are not cached for these builds: `mbx` caches links only for the
  host, and both musl scripts pass an explicit `--target`.

Byte identity is not checked by any job. A `runtime-reproducible` job built the
runtime a second time in a different target dir and compared the bytes; it was
dropped in the change that added the cache. The deploy gate already keys the
image on those bytes, so a break reaches it as a changed tag that rolls the
runtime out instead of as a red job: the two rules above, not a comparison, are
what keep the shipped bytes stable.

The darwin cross build (`cargo zigbuild`) is not wrapped: `mbx` wraps `build`,
`check`, `test`, `clippy` and `run`, not third-party Cargo subcommands.

## Local use

```sh
bash scripts/install-mbx.sh     # pins the same client CI uses
mbx build --manifest-path rig-cli/Cargo.toml
```

Without `MBX_REMOTE_*` the store is local (`~/.cache/mbx`). `mbx setup` installs
a `cargo` shim if plain `cargo` should go through it too. Ask for a read token to
share the server's cache.

## Known limit

The server has no deletion endpoint and no blob expiry for filesystem storage,
so `mbx-cache-data-fast` grows until it is pruned. When the volume matters,
delete blobs older than a few weeks under `/data` and then sweep metadata:

```sh
MBX_CACHE_DATABASE_URL=… mbx-cache --sweep-metadata-older-than-days 35
```

A client that cannot fetch a blob treats the action as a miss and recompiles, so
pruning costs one cold build, never a wrong result.

## As built (2026-11-28): the volume is on the SSD pool

CI reported `remote cache blob upload failed` on every job: 62 MB blob PUTs and
pack uploads aborted after 30 s while the rest of the build was fine. The
server's own `/metrics` named the cause — `mbx_cache_pack_storage_get_duration_seconds`
showed 11 476 blob-pack reads averaging 1.5 s each, and 417 of 1 839 pack
downloads ended `cancelled`, i.e. the client gave up mid-transfer. The blobs
were on `slow-disposable`, the spinning-disk pool (22 TB, 96 % full), while the
`fast-disposable` SSD pool sat at 46 %.

- `kubenix/services/mbx-cache.nix` moves the volume to `fast-disposable`. The
  PVC is named `mbx-cache-data-fast` because `storageClassName` is immutable and
  a rename lets `reload-service.sh` create the new volume; the old
  `mbx-cache-data` PVC stays bound and unused until it is deleted. The cache is
  rebuildable, so the move costs one cold build.
- `.mbx` raises the client's attempt timeout and write-stall budget to 120 s, so
  a large blob on a busy runner is not aborted while the server is still writing
  it, and one aborted attempt no longer exhausts the job's whole upload budget.

Wiping one side of the cache is not enough, and the first attempt at the move
proved it. The metadata row is what makes a blob visible, so with the old rows
and the new empty volume every read of a visible blob missed storage, made the
server forget the row, and paid a write for it. A cold burst of those held all
32 pool connections past the 30 s acquire timeout (`database pool exhausted`,
`503`), so the warm-up that should have refilled the cache never ran.

The service now owns `mbx-cache-fast` (secret `mbx-cache-db-fast`) next to the
fresh volume, so row and file start empty together. The old `mbx-cache`
database, its `mbx-cache-db` secret and the `mbx-cache-data` PVC stay until they
are removed; the Database is `deletionProtected`, so removing it is a deliberate
two-step.

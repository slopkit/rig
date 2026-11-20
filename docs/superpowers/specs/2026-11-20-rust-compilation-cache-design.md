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
| Blobs | filesystem, PVC `mbx-cache-data` on `slow-disposable`, 100 GiB |
| Metadata | PostgreSQL through `db-operator`, secret `mbx-cache-db` |
| Tokens | `MBX_CACHE_TOKENS_JSON` in the `mbx-cache-tokens` secret from `nix-secrets/omega/mbx-cache.yaml` |
| Namespace | `slopkit/rig` |
| Backup | none — the namespace's own `mbx-cache` Schedule takes it out of k8up's automatic daily backup |

Two tokens are granted: a read-only one for `slopkit/*` and a read-write one for
`slopkit/rig`. CI receives the read token in a masked, unprotected variable
(`RIG_MBX_TOKEN`) so merge-request pipelines can restore outputs, and the write
token in a masked, **protected** variable (`RIG_MBX_WRITE_TOKEN`) so only a
protected-branch pipeline publishes. The server also enforces the split: a read
token cannot write even outside `mbx`.

## Where CI uses it

`.gitlab-ci.yml` carries two hidden jobs:

- `.mbx-install` puts `$HOME/.local/bin` on `PATH` and runs
  `scripts/install-mbx.sh`, which installs the pinned static-musl release once
  per runner home and verifies its SHA-256.
- `.mbx` extends it with `MBX_REMOTE_URL`, `MBX_REMOTE_NAMESPACE` and the token
  that the pipeline holds, and prints one line when it holds neither.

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
- `runtime-reproducible` builds with its own empty `MBX_CACHE_DIR` and no
  remote. Restoring the shipped build's outputs would compare a build with
  itself.
- Native links are not cached for these builds: `mbx` caches links only for the
  host, and both musl scripts pass an explicit `--target`.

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
so `mbx-cache-data` grows until it is pruned. When the volume matters, delete
blobs older than a few weeks under `/data` and then sweep metadata:

```sh
MBX_CACHE_DATABASE_URL=… mbx-cache --sweep-metadata-older-than-days 35
```

A client that cannot fetch a blob treats the action as a miss and recompiles, so
pruning costs one cold build, never a wrong result.

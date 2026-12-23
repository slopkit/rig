# AGENTS.md — architectural choices for SlopKit Rig

Guidance for humans and coding agents working in this repository.
Product decisions that constrain implementation live here. **Accepted
Architecture Decision Records (ADRs)** live under [`docs/adr/`](./docs/adr/)
(index: [`docs/adr/README.md`](./docs/adr/README.md)). Design drafts, plans, and
backlog live under `docs/superpowers/`.

## Compatibility

We are building this from scratch and have **no users yet**. Do not keep
backwards-compatibility shims for on-disk layouts, card fields, API shapes, or
published image formats. Change the contract. When the runtime HTTP/API/attach
contract changes, bump the shared release version: the root `VERSION` file,
mirrored in `package.json` and `client/package.json`. The default-branch
pipeline does that for you (`set-version` / `commit-version` in `.gitlab-ci.yml`
run `scripts/bump-version.ts patch`). When the image or store
format changes, republish — do not detect and unpack an older layout.

## Three projects

This system is **at least three products**. Keep boundaries clear — do not conflate them in one binary or one deployable.

| Project | Responsibility | Talks to |
|---|---|---|
| **`rig` (CLI)** | Author, inspect, build, pull/push layers & agents; local `build` / materialize; talk to registries and to a running runtime | registries, **runtime** API, local Nix/devenv |
| **`runtime`** | Session lifecycle + backends (`firecracker`, `nix`, …); TLS API; ACP bridge; attach PTY; sandbox enforcement; suspend/resume | Firecracker/KVM or nix; clients via API |
| **`hub` (website)** | Browse/search/publish agents & layers; docs; install one-liners; human-facing registry UX | registry backend / artifacts |

Shared **definitions** (Nix modules, example `layers/`, `agents/`, SecretSpec fragments) are inputs consumed by `rig` and baked/run by `runtime` — not a fourth product, but a shared package of schemas/modules.

```
rig build/pull/push  ──►  named registries  ◄──  hub (browse/publish UX)
         │                         │
         └────────►  runtime API (sessions, attach, ACP)
```

- **Remote layer fetch** is core for **`rig`** (registry client) from day one (does not require hub).
- **Hub** is a **first-class product** but **postponed**: scaffold at `hub/` with [`hub/AGENTS.md`](./hub/AGENTS.md); design draft + roadmap item — do not implement the website in current foundation work.
- **`rig` does not embed the runtime**; it calls **runtime** over TLS + API token (local runtime optional for debug).
- **Hub does not run agents**; when built, it browses/publishes registry UX and points install flows at `rig`.

## Product shape (cross-cutting)

- **Layers** compose skills, MCP, secrets, packages, configs, sandbox policy, hooks, triggers, trigger providers, and layer dependencies.
- **Nix is the source of truth**; OCI images are an optional export of the same build.
- **Named registries** may expose nix binary-cache and/or OCI transports under one name.
- **ACP** is the streaming API for editors/CI (full agentic context). **AG-UI** is deferred (roadmap).
- **`rig attach`** targets a **runtime** session’s harness UI (incl. remote). An agent whose compose declares `tty` (OpenCode: its TUI on a fork of the session's conversation) gets that terminal; one without it gets its process output, or its transcript read-only when no agent process runs (Flue).
- Active harnesses: **Claude Code**. Claude is a module under `modules/harness/` that generates its own config from native skills, hooks, and models; the CLI and its ACP service come from the composed `layers/claude-code` layer (`agents/claude-code`). OpenCode is the composed `layers/opencode` layer, not a harness module. Agents that run OpenCode compose `opencode` (including `slack-agent` and `deepwriter`). Add a harness by adding a module — do not special-case tools in `materialize.nix`.

## Nix builds — do not reimplement in TypeScript

We use **Nix for evaluation and materialization on purpose**. Nix is good at
reproducible composition, dependency closure, and store-backed builds. That is
not an implementation detail of `rig` — it is an architectural constraint.

**Flake architecture (ADR):** layer flakes expose one self-contained `layer`
module; agent flakes expose `agent` plus their packages. The engine owns
`lib.eval` / `lib.materializeAgent`, and `rig.lib.workspace` binds local modules
and flake inputs into one catalog. Local examples and remote repos use the same contract.
See [`docs/adr/2026-08-30-flake-architecture-adr.md`](./docs/adr/2026-08-30-flake-architecture-adr.md).
Compose via `nix build <agent-flake>#default -o .agent` — not impure `--argstr root`.

**A layer carries its own source directory.** The `layer` module has a `source`
option. `rig.lib.workspace` injects the directory each assembled layer came from
(`layers/<name>`, a flake input's `outPath`, or `layers/base`) as a default, and
a standalone layer sets `source = ./.`. `lib.eval` exports it as the catalog
entry's `dir`, which `rig publish` archives as that layer's flake. A consumer
composing kit layers therefore passes `layerModules` and never enumerates sibling
layer directories; `layerDirs` stays as a fallback for a module with no `source`.

**Root devenv (ADR):** repo-root devenv / direnv is **monorepo DX only** — no agent
layers, no devenv `profiles`. Agent toolchains live in session roots
(`rig build` → `rig shell` / `rig attach`). See
[`docs/adr/2026-09-01-root-devenv-dx-only-adr.md`](./docs/adr/2026-09-01-root-devenv-dx-only-adr.md).

**Image refs and addresses:** an image is `[registry/]name[:tag][#sha256:<hex>]`; `@`
never separates a tag, it names a runner in an address (`name:tag@runner/session`,
parsed by `rig_core::core::address`; images by `rig_core::core::image_ref`). Canonical
addresses are `rig://<runner>/sessions/<name>` and
`rig://<registry>/<agents|layers>/<name>[/tags/<tag>|/digests/sha256-<hex>]`. Design:
[`docs/superpowers/specs/2026-11-29-run-export-overlays-design.md`](./docs/superpowers/specs/2026-11-29-run-export-overlays-design.md).

**S3 image repos:** `rig publish s3://bucket[/prefix]/{agents|layers}/name:tag` or
`rig publish repo.slopkit.dev/<name>:latest` (optional path; otherwise cwd is searched for
agent/layer config) uploads a **Nix binary cache** at `$repo/cache/` plus business
cards and a repo home page. `rig publish --all <repo>` covers the whole catalog,
minus a layer or agent that sets `publish = false`, and minus every agent that
composes such a layer, because an agent root merges its layers' packages and
would build the opted-out one anyway. A layer root carries only that layer's own
packages, so a layer built on an opted-out layer still publishes. The `chromium`
layer opts out: it builds from source for about an hour and needs more disk than
the CI runner has, so it is published by name from a machine that can hold the
build. HTTPS image refs **are** the card URLs
(`https://host/agents/<name>/tags/<tag>`). Cards, `card.json`, and avatars live under
that key (`object_prefix`); a digest-pinned card lives under
`<name>/digests/sha256-<hex>`. `s3://…/agents/name:tag` is the S3 identity; its public
website URL is the same `/tags/<tag>` object. `card.json` has
`storePath` when the image is a session root (optional `materializeStorePath`);
it does not list the closure. `sizeBytes` is the compressed unique NAR download
(`FileSize`) of a fresh pull: for agents, unique(root∪home). `homeSizeBytes` is
the unique FileSize of home NARs not already in the session root. Agent layer refs
are incremental (shared NARs belong to the first composed layer). `systems[system]`
repeats store paths and those sizes. Pull subtracts paths already in the dest store. Package-less
layers omit `storePath`.

**Image digests.** An image's identity is its OCI manifest digest for one system
(`rig_core::oci`): one deterministic tar+zstd layer per store path (sorted entries, uid/gid
0, mtime 1, fixed zstd level), annotated with the store path, NAR hash, NAR size and
references; a minimal config blob (`kind`, `name`, `system`, root and home paths — not the
card, so a description edit keeps the digest). `rig publish` computes it from
`nix path-info --recursive`, caching one blob per store path under
`$XDG_CACHE_HOME/rig/oci/`, and stamps `digest` on the card and on
`systems[s].digest`. The card is written under `/tags/<tag>` and again under
`/digests/sha256-<hex>` for each digest, which is where a pinned pull (`name#sha256:…`)
reads it; a pin naming another system's digest is refused with the host's. A published card
without `digest` counts as changed and is republished. rigdb's `image_digests` table keeps
every digest a tag has pointed to, with the card it came with, so a pin still finds its
store paths after the tag moved; a session record carries `imageDigest`.
**Image files.** `rig agent export <ref> -o x.rig [--system a,b] [--runnable]` writes an OCI
image-layout tar (`rig_core::oci::archive`): `index.json` names the per-system rig index
(tagged) and the card as an artifact manifest whose `subject` is that index, so the card
never enters a digest. Small JSON blobs come before layers, so `rig agent import` and
`rig run ./x.rig` stream: a layer whose path `$RIG_DATA_DIR/store` already has is read past,
any other is decoded straight into a NAR (`oci::nar`, no unpacking), checked against its
`narHash` annotation, and `nix copy`'d from a `file://` staging cache with
`require-sigs false`, the same step a pull takes. Import records the card in rigdb, so the
local runtime runs the image offline by digest; `rig run ./x.rig@runner` sends the file to a
remote runner's `POST /v1/images` instead (see closure push under terminal runs). The layer encoder writes names and link targets as bytes — the tar crate's `Path`
helpers normalize `.././a`, which breaks the NAR — and the per-path cache key carries an
encoding version (`LAYER_ENCODING`) to bump whenever the bytes change. `--runnable` adds a
`docker load`/`podman load` image (`oci::runnable`): the 97 most depended-on paths keep their
rig layer, the rest share one, plus a root-links layer and a writable home with
`copies.json` applied; the entrypoint is the `services.json` work service. Docker's legacy
`manifest.json` rides along because podman refuses a layout with several images. It runs
without the runtime's sandbox, secrets, sessions and triggers.
**OCI registries.** `rig agent push <ref> oci://host/repo:tag [--runnable]` writes one index at
the tag (`rig_core::oci::registry`): container images first, so `docker pull` takes one, then the
rig manifests marked by `artifactType`, which is how `rig pull oci://…` and the runtime pick
theirs; the card is a blob the index names in `org.slopkit.rig.card`, plus an artifact manifest
whose `subject` is the index. The `oci://` scheme is what routes a ref to a registry instead of a
card repository; the inventory key is `oci://host/repo:tag` (a digest-only pull keeps its
`#sha256:…`, never `:latest`). A registry scopes blobs per repository, so push records which
repository holds each blob in `$XDG_CACHE_HOME/rig/oci/registries/<host>.json` and opens the
upload with `?mount=<digest>&from=<repo>`: a declined mount is an ordinary upload session, never
an extra round trip. Pull fetches only the layers whose store paths the store lacks, decodes them
in parallel, and installs through the same staging cache as an archive import. `localhost`,
loopback and `RIG_INSECURE_REGISTRIES` hosts speak plain HTTP; credentials come from
`RIG_REGISTRY_USERNAME`/`RIG_REGISTRY_PASSWORD`, then docker/podman `auths`.
**Session overlays.** `rig session export <s> -o x.rig` / `rig session push <s> oci://…`. The
runtime cuts the overlay (`POST /v1/sessions/{id}/export`, administrative token only: it carries
the create-time `env`) as queued work in the session's turn FIFO (`enqueue_session_work`), so the
snapshot lands between turns, and `--now` skips the queue. The hold covers only a reflink snapshot
of the home, the workdir and the `/nix` upper (`session_overlay.rs`); parts are built from the copy
afterwards. Parts: `overlay.json` (record, deleted home paths, the upper's store paths with their
info from the session's store DB), `secrets.json`, `home.tar.zst` (only what differs from the base
home: materialize output plus `copies.json` sources, recorded on `SessionFs.materializePath`),
`transcript.ndjson.zst`, `logs.ndjson.zst`, `workdir.tar.zst` (a git checkout carries `.git` and
what git does not ignore; anything else whole), and one `store/<base>.tar.zst` image-style layer
per added store path. The runtime never holds the user's keys: it streams the plain parts, and the
CLI age-encrypts each as it arrives (`rig_core::oci::overlay::seal`). Only the manifest is
plaintext — part names and sizes, `org.slopkit.rig.base` (the base digest), recipient
fingerprints, store-path annotations — never the session name or agent. Recipients are the
user's `~/.ssh/*.pub` plus `--to`; identities are `RIG_AGE_IDENTITY` files, then
`~/.ssh/id_ed25519` and `id_rsa` (a passphrase prompt only for the matching key).
**Forks.** `rig run ./x.rig` (or `oci://…` naming an overlay) decrypts on the CLI and streams the
plain parts to `POST /v1/sessions/import` (administrative): `fork_overlay` installs the store parts
into the shared store, unpacks the workdir as `persistent:<new id>`, imports transcript and logs,
pins the agent to `agent#<base digest>`, and seeds the home (`SessionSpec.homeSeed`, applied by
`session_fs::apply_home_seed` over the materialized home, then the recorded deletions) before
anything starts. A runtime refuses to pull an overlay ref with `OVERLAY_REF_MARKER`; only then does
`rig run` fetch and fork it, so an image run pays no probe. `rig session move <s> @runner` is
export + import + stop through the CLI; a failed copy is deleted and the source keeps running.
`--pull missing|always|never` (`rig run`, `rig session create`, the create body's `pull`)
picks the source: inventory first, registry only, or offline. Without it a digest pin
resolves locally first, and a tag asks the registry first and falls back to the inventory
when the registry is unreachable, so a pulled image runs offline.
`nix copy` walks `narinfo` and stores each path once — two agents that share a
layer, or two layers that share glibc, reuse the same cache object. The runtime
realizes into `$RIG_DATA_DIR/store` (on the relay PVC). Push credentials come from
the **secretspec SDK** (`scopes.s3`). Pull is anonymous. Bare `name:tag` walks
`repositories` in the user-global config (`$XDG_CONFIG_HOME/rig/config.toml`). See
[`docs/rig.config.toml.example`](./docs/rig.config.toml.example) and
[`docs/superpowers/specs/2026-09-02-nix-binary-cache-images-design.md`](./docs/superpowers/specs/2026-09-02-nix-binary-cache-images-design.md).

| Concern | Owner | Not allowed |
|---|---|---|
| Read layer/agent declarations (`compose`, skills, MCP, sandbox, files, hooks, secretspec) | **`nix eval`** via `rig.lib.workspace` and engine `lib.eval` (wrapper: `rig/src/lib/nix-eval.ts`) | Regex / hand parsers over `default.nix`; scanning a workspace tree as the API |
| Compose + materialize `.agent/` (merged files, sandbox policy, native skills, `mcp.json`, collected `services.json`, secretspec extends, compose metadata, **all** harness configs) | **Nix derivation** via engine flake `lib.materializeAgent` / agent flake `packages.default` | Reimplementing merge/build in TypeScript; **copying store outputs with Bun/Node**; Bun-fetched skills; hand-written `opencode.json` in model/tool layers |
| Registry pull/push (**flake refs + locks**), runtime HTTP/ACP/attach CLI | **`rig` (Bun)** | Embedding a second composition engine; injecting absolute cache dirs into materialize; treating registry pull as a source-tree copy for builds |

Rules for agents and humans:

1. **One eval path** — every feature that needs Nix module data goes through `rig.lib.workspace` / engine `lib.eval` (wrapper: `rig/src/lib/nix-eval.ts` → targeted `.#rig.catalog` outputs). Do not add a second parser.
2. **Build in Nix** — if the output is a composed agent artifact (or anything that should be bit-reproducible from layers), extend the engine flake / agent flake. `rig build` runs `nix build <agent-flake>#default -o <dir>`; it must **not** `cp` from the nix store into a hand-made tree.
3. **Thin CLI** — TypeScript may orchestrate (args, registries as flake refs, `nix build`/`nix eval`, talking to **runtime**). It must not become the place where layer merge semantics live or where build products are reconstituted.
4. **Why** — one composition semantics (module system + flakes), cacheable builds, local and remote layers/agents interchangeable, no drift between devenv and materialize, no fragile text munging of Nix.
5. **Nix-only tests** — composition/materialize must be proven by flake `checks` (`bun run test:nix` → `nix flake check`). Those checks must not depend on `rig/` or `runtime/` Bun trees.

When tempted to “just parse the nix in TS,” “merge files in the CLI,” or “copy the store path into `.agent` with Bun,” stop and extend the Nix side instead.

## Repo layout (monorepo)

Prefer a **monorepo** with three project roots (shared modules alongside):

```
rig/                 # CLI (Bun) — build, pull/push, materialize, talk to runtime
runtime/             # session lifecycle + backends (separate package/process)
hub/                 # website (postponed; scaffold + hub/AGENTS.md)
modules/ agent layers agents/   # shared Nix definitions + examples
docs/adr/            # accepted Architecture Decision Records
docs/superpowers/    # specs, plans, research, roadmap
```

Do not put runtime code under `rig/`. Do not put hub UI under `runtime/`.

## Runtime backends (split; pluggable)

Backends are a **first-class seam**. The **runtime** project never assumes one VMM.

| Backend id | Role | Memory suspend (Postgres hot) | Platforms (v1) |
|---|---|---|---|
| **`firecracker`** | Production sandbox microVM | **Yes** (Firecracker snapshot) | Linux/KVM |
| **`nix`** | Raw Nix / devenv on the host (or thin jail) | **No** | Linux (dev focus); faster iteration / debug |
| *future* | `qemu`, `quicksand`, OCI **`container`**, … | Per backend (container = **no** RAM resume) | See roadmap — **not locked** |

- Select via **config default** and/or **CLI/API** (`--backend firecracker|nix`).
- Same agent definition and (where applicable) same guest rootfs contract; only the backend changes.
- Cross-platform MicroVM options (`qemu` / `quicksand` / …) are **deferred and unlocked** — `docs/superpowers/roadmap.md`.

## Runtime version (runtime contract)

`GET /healthz` and `rig runtime status` report `{ ok, service, version }` — **not** a capabilities list. Rig starts or recycles a background runtime when that `version` does not match this checkout (root `VERSION` → `RIG_RUNTIME_VERSION` in `rig-cli/build.rs`; the runtime reports `RIG_RELEASE_VERSION` when set, else the baked value — see `runtime_version()` in `runtime-rs/crates/rig-runtime-core/src/version.rs`). A mismatch prints `rig: background runtime version … ≠ … — restarting it`, unless sessions are running: then it keeps the old runtime and says to use `rig runtime restart`. Recycled output is reproducible (remapped paths, `gzip -n`) because the deploy gate keys the image on its bytes.

**When the runtime HTTP/API/attach contract changes, bump the shared release version (root `VERSION`).** A default-branch push that changes code does this automatically (see [CI build triggers](#ci-build-triggers)): `set-version` runs `scripts/bump-version.ts patch`, `commit-version` pushes `chore(release): <version> [skip ci]`, and the pipeline publishes the runtime binaries to the generic package `rig-runtime/<version>`. That is how already-running background processes get replaced. Do not reintroduce capability negotiation.

## Rust compilation cache (mr boxington)

CI compiles `rig-cli` and `runtime-rs` through [mr boxington](https://mr-boxington.jdx.dev/) (`mbx`), a compiler-level cache for Cargo. Outputs travel through the self-hosted cache server on omega (`https://mbx-cache.techtailors.net`, `nix-configs` `kubenix/services/mbx-cache.nix`; filesystem blobs on a PVC, metadata in PostgreSQL, no backup) in namespace `slopkit/rig`. Merge requests inherit the masked `slopkit` group variable `MBX_CACHE_TOKEN` (read-only), protected branches also get this project's `MBX_CACHE_WRITE_TOKEN`, so only they publish. `slopkit/cram` uses the same server in namespace `slopkit/cram`. `scripts/install-mbx.sh` pins the client (static musl — a glibc binary cannot start on NixOS); `scripts/build-*-musl.sh` use `mbx build` when it is on `PATH` and plain `cargo build` otherwise, with `MBX_SHARE_OUT_DIR=0` so the shipped bytes do not depend on the cache location. Design: [`docs/superpowers/specs/2026-11-20-rust-compilation-cache-design.md`](./docs/superpowers/specs/2026-11-20-rust-compilation-cache-design.md).

## CI build triggers

Build, publish, and deploy jobs run only when one of the paths in the `.rig-code-paths` anchor
changes. That list covers the CLI, runtime, layers, modules, agent images, the lockfiles, the
pinned `rust-toolchain.toml`, and `.gitlab-ci.yml` itself. A change that touches only `docs/`,
`hub/`, `.slopkit/`, or Markdown skips those jobs, so a docs MR builds no binaries and deploys
nothing. `publish-npm` uses its own narrower list (`client/**`, `package.json`, `bun.lock`,
`.npmrc`, `.gitlab-ci.yml`).

`deploy` still runs on every code-path push, but `scripts/deploy-gate.sh` decides whether the
*runtime image* changed: it hashes `dist/rig-runtime-linux-x64.gz` + `Dockerfile` + `deploy.nix`,
names the tag `img-<hash>` (`GIT_COMMIT`, which the Push component appends to
`$CI_REGISTRY_IMAGE/$app/$component:`), and exits 0 when the live deployment already runs it.
The gate runs as a child process, so it cannot export into the job shell: it writes
`deploy-image.env`, and `deploy` sources that file with `set -a` before the Push component builds
the image. Drop the source and the image is tagged with the commit SHA again, the live tag never
equals `img-<hash>`, the skip never fires, and every push (including a CLI-only or layer-only one)
restarts the runtime. `deploy-image.env` also carries `RIG_DEPLOY_SKIPPED` so `wait` skips its
rollout check. `scripts/test-deploy-gate.sh` guards that handoff with a stub `kubectl`; the
`deploy-gate` job runs it. Docs, CLI, layer and release-only commits therefore deploy nothing and
restart no session — automatically.
That only works because the runtime build is reproducible: `scripts/build-runtime-musl.sh`
remaps the checkout/cargo/target paths, CI gzips with `-n`, and the release version comes from
`RIG_RELEASE_VERSION` at runtime instead of being compiled in. Nothing in CI rebuilds and compares
the artifact, so a change that breaks byte identity (a new embedded path, a non-deterministic
build) reaches the deploy gate as a changed tag and rolls the runtime out.

The `test` job lints before it tests. A first loop runs `cargo clippy --all-targets -- -D warnings`
and `cargo fmt --all -- --check` for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml`. A second
loop then runs `cargo test` for both. Every lint verdict lands before either test build, so a
`rig-cli` lint failure cannot hide whether `runtime-rs` compiles. Job 74974 was the first kind: it
aborted on a lint before reaching the `runtime-rs` tests, which had never been compiled. Log lines
read `lint: <manifest>` and `test: <manifest>`. It is still one job, so a `runtime-rs` lint failure
still prevents the `rig-cli` test run.

`pkgs.stdenv.cc` in `devenv.nix` gives a developer checkout a linker, not an agent session root
([root devenv ADR](./docs/adr/2026-09-01-root-devenv-dx-only-adr.md)).

Rust has one compiler: the stable release in the root `rust-toolchain.toml` (`1.99.1`), the same
one every SlopKit Rust repo pins. `rust-toolchain-drift` (`scripts/check-rust-toolchain.sh`) fails
when CI, `scripts/lib/rust-toolchain.sh` (the one copy the three release scripts source),
`devenv.nix`, or `layers/rust` disagree, when one asks for an unpinned channel (`nightly`,
`stable.latest`), or when a remote flake loses its rev. Bumping the release can need a newer
rust-overlay rev, bumped in every file at once. A new compiler path goes into that script's list.
Compiles run through `mbx` (dev shell and CI), so prefer `mbx build`,
`mbx clippy`, `mbx test` over bare `cargo`. Why stable over nightly:
[`docs/superpowers/research/2026-10-09-rust-nightly-toolchain-pin.md`](./docs/superpowers/research/2026-10-09-rust-nightly-toolchain-pin.md).

The `test` job's manifest loop is split so every `clippy --all-targets -- -D warnings` and
`fmt --check` for `rig-cli` then `runtime-rs` runs before either `cargo test`. `set -euo pipefail`
stops at the first failure, so the old single loop let a `rig-cli` lint kill the run before
`runtime-rs` was ever compiled — that is how job 74974 hid these tests. Keep the two passes in that
order; a `rig-cli` lint failure must stay a `rig-cli` verdict. The job adds `pkgs.gcc` to its own
`nix shell`, so these tests do compile in CI — and the job's log is where a green run proves it.

The repo-root devenv (Linux) carries `pkgs.stdenv.cc` next to the pinned `rust`, because
`cargo check --workspace` builds host proc-macros and otherwise dies at the link step with
`linker 'cc' not found`. It stays off darwin, where devenv already has the Apple toolchain and a
nixpkgs `cc` would shadow it. This raises the ceiling for a developer checkout only: the `rig`
session-root container has neither cargo nor a C compiler, so clippy and `cargo check` there remain
CI-only, and inspection is not compilation.

`set-version` and `commit-version` sit behind the same anchor, so a docs-only push to the default
branch does not bump `VERSION`. A manual (web) pipeline has no push event, so GitLab evaluates
`changes` as true and an operator can force a full run. Add a new source directory to the anchor
when changing it should trigger a build.

`commit-version` pushes the bump, so it can race a docs commit that lands while the pipeline runs.
It commits on top of `$CI_COMMIT_SHA`, fetches `$CI_DEFAULT_BRANCH` with the push token, rebases
onto that tip, and only then pushes. A plain `git push` here is rejected as non-fast-forward and
loses the bump; the rebase keeps it on top of the concurrent docs commit.

Anything that `needs: deploy` takes the same gate. The push component's `wait` needs `deploy`,
which that rule skips on docs-only changes, so the pipeline failed with `'wait' needs 'deploy' but
'deploy' does not exist`. The root `wait` job extends `.push:wait`, repeats `deploy`'s gate plus a
manual web pipeline, and marks the need optional (`needs: [{ job: deploy, optional: true }]`).

## Sessions

- Sessions have a stable **id** and an optional unique **name**.
- Names are first-class addresses: `rig attach review-mr-42`, API `/v1/sessions/by-name/review-mr-42`, etc.
- **Create may include initial work** in one request (no create-then-message round trip required):

  `POST /v1/sessions { name?, agent, backend, work?: { prompt, context? }, env?, … }`

- **Context is session-scoped.** The runtime keeps one JSON object per session at `$HOME/context.json`. `work.context` deep-merges into that object before the harness runs, and the harness receives the merged result: service work over HTTP gets `{ conversationId, prompt, context }`, and the argv runner gets `--id` / `--message` / `--data`. Triggers default the merge to the webhook `payload`, so a tool reads the triggering event from `context.json` instead of re-rendering the prompt. Writes take a per-session lock and go through a temp file then rename, so a concurrent reader never sees a partial object.
- **Context becomes env only where a layer says so.** A layer (or an agent) declares `contextEnv`: env name → dotted path into `context.json` (`CI_PROJECT_ID = "projectId"`). Materialize collects the map and writes it to `runtime.json` `contextEnv`. Each turn builds the harness env from layer secrets, create-time `env`, then that map, so the map wins on a shared name. The `nix` backend resolves the map once, when it starts the session services; there a service's own `service.env` wins over it, and the read happens before the first turn merges `work.context`, so a value only the first turn supplies reaches a running service after that service restarts. Later compose entries win on the same env name; the agent overlay wins last. A value that is missing, empty or not a string/number/bool is skipped. The runtime names no `CI_*` key and hardcodes no forge host: `CI_PROJECT_DIR` is always `/home/agent/workdir`, and `CI_API_V4_URL` is `https://<GITLAB_HOST>/api/v4` only when `GITLAB_HOST` resolves (from the layer secrets, or session env for the harness). An agent that needs `CI_PROJECT_ID`, `CI_MERGE_REQUEST_IID` or `CI_PROJECT_PATH` gets them because a layer in its compose declares them.
- **Create-time `env`.** `POST /v1/sessions` takes a per-session `env` map of strings. The runtime persists it with the session and merges it over agent secrets for the harness process and, on the `nix` backend, for the stdio MCP servers and session services declared in `services.json`. That is how a caller passes per-session secrets the shared runtime env does not carry. Runtime-set `CI_*` values and a layer's own `service.env` override `env` in turn, so `FLUE_LISTEN` and the bound port stay authoritative. Resume replays it from the persisted record. Trigger ingress seeds the same map from the JSON-object `x-kit-session-env` header at create, then strips that header before handlers or Mustache templates see it. That is where per-role credentials live: the runtime holds no `KIT_TOKEN_<ROLE>`. A missing, non-object, or non-string-valued header is ignored — the session is created with an empty env and no error. The `clone` workdir takes its Git credential from the layer-declared secrets (a composed layer must declare `GITLAB_TOKEN`), so a session-env token reaches the harness and the session services only.
- Idle policy may **suspend** (`firecracker`) or leave warm (`nix`).
- **Aging.** A runtime reaper (`RIG_LIFECYCLE_TICK_MS`) archives an `idle` session after the agent's `lifecycle.idleTimeoutMs` (fallback `RIG_SESSION_IDLE_TIMEOUT_MS`, 15 min) and a `stopped` one after `RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS` (1 h, anchored on `stoppedAt`, which `stop` sets and `resume` clears), then recycles an `archived` one after the agent's `lifecycle.recycleAfterMs` (fallback `RIG_SESSION_RECYCLE_AFTER_MS`, 23 h). Recycle copies `context.json` and the declared keep paths into `sessions/<id>/state/` and removes home, clone workdir and the session's own `workdirs/<id>`. It never touches a `host` workdir or a shared persistent one: the removal (`remove_contained` in `sessions.rs`) deletes a symlink instead of following it, stops at a mount point, and skips the workdir the session does not own. A `host` workdir is not under the session dir at all; bwrap binds it inside the sandbox's mount namespace, and `home/workdir` is at most a link to the guest path. Design: [`docs/superpowers/specs/2026-12-19-t3-session-lifecycle-design.md`](./docs/superpowers/specs/2026-12-19-t3-session-lifecycle-design.md).
- The runtime persists sessions in `$RIG_DATA_DIR/rigdb.sqlite` and resumes running/idle/creating ones on listen. Transcript updates and log frames are **read per session when a client attaches**, never replayed at startup: the `session_updates` / `session_logs` tables are whatever the deployment has accumulated, so a startup replay costs the whole table in RAM and OOMs the pod (4.2 GB of rows became 18 GB of RSS on agentix, took longer than the liveness grace to read, and restart-looped). Recovery runs in the background while the API already serves requests, so `resume`, recovery, and work delivery serialize on one per-session runtime lock: a turn delivered mid-start waits for the service instead of reading a half-started port. `start_session_services` writes the rebound `services.json` only after every service is listening, and rolls the started processes back if that write fails.
- **Session status brackets a turn.** Create and resume leave a session `idle` once its processes are up: warm, with no turn in flight. Each queued turn flips the record to `running` inside the queued work and back to `idle` when the harness returns, so a turn still waiting in the FIFO never reports the session as running while an earlier turn is the one executing. `set_live_status` writes only while the record is still `creating` / `running` / `idle`, so a turn that settles after a client stopped the session does not resurrect it. The web detail page polls `GET /v1/sessions/:id` every 5 s to repaint the status chip.
- CI **attaches** to named/id sessions. Webhook ingress **upserts** a session from the trigger `session` Mustache (Slack: workspace + channel, prefixed with the agent leaf), else the agent image name; create if missing, prompt if live (`running` or the warm `idle`), live NATO sibling if that name is dead, 409 only when `?session=` pins a stopped/failed session. They do not spawn ad-hoc runtimes outside the runtime.

### Transcript stream

A session turn **streams**: harness updates reach the ACP bridge while the agent works, not at turn end. That is what makes the Session tab and `/transcript` render a reply as it is written instead of in one block at the end.

- `enqueue_session_turn` (`runtime-rs` `session_turn.rs`) builds `bridge_update_callback` and hands it to every `run_session_harness` call, so each update is pushed into the bridge during the run. The bridge appends it to the session log store (fan-out to the logs WebSocket) and persists it for replay after a restart.
- `complete_session_turn` records the collected `updates` only when the harness did not stream them. Harnesses that pass no callback (the argv runner) rely on that path; a streamed ACP/HTTP turn pushes them live. A streamed turn that produced no updates still records `output`, so an ACP timeout or a closed peer reaches the transcript.
- `streamed_updates` may be true only when a callback actually consumed the updates live. Say true with no callback and completion skips the collected copy, so the turn never appears. Say false after streaming and the collected copy duplicates the streamed one.

### Session filesystem (`nix` backend)

On `session create`, the runtime prepares a per-session volume tree and records mounts on the session:

- **On disk:** `$RIG_DATA_DIR/sessions/<id>/home` (persisted `$HOME`, holding `context.json`), `workdir/` (clone/persistent kinds), `root-path` (Nix store path of the devenv-evaluated root), `meta.json`.
- **Inside the root** (bubblewrap today; Firecracker guest later): `/` = devenv-evaluated env; `$HOME=/home/agent` with materialized agent files at the home root (no `.agent` wrapper); cwd `/home/agent/workdir` (bind of host path, clone, or persistent volume).
- **Guest workdir is the client's path.** A session records `guestWorkdir` (`SessionFs`, `meta.json`, and the create body's `guestWorkdir`): the path the workdir appears at inside the sandbox. An editor sends its project directory as ACP `cwd`, the runtime binds the host workdir there and `--chdir`s to it, so a path an agent prints is a path the editor can open. The session root is read-only, so the first component of a client path becomes a writable tmpfs and the ancestors are created inside it; `/home/agent/workdir` is a symlink to the guest path, which keeps `CI_PROJECT_DIR` (now the guest path) and layer commands like `./harness/opencode/acp.sh` working. The runtime writes that link into the session home when it prepares the session (replacing the default layout's empty `workdir/`), not bwrap: `/home/agent` is a writable bind of the home, so a link bwrap wrote there would persist and the next spawn would fail on the existing entry. `bwrap::guest_workdir_error` refuses relative paths, `..`, empty segments, reserved top-level directories (`etc`, `nix`, `proc`, `dev`, `sys`, `usr`, `bin`, `sbin`, `lib`, `lib64`, `tmp`, `var`, `run`, `boot`) and anything inside `$HOME`. Sessions created without a client path keep `/home/agent/workdir` byte for byte, so triggers and web-created sessions are unaffected. The files routes list and preview the workdir under the guest path, not the old prefix.
- **Uploads.** `POST /v1/sessions/{id}/files?path=<relative>` writes into `$HOME/uploads/<relative>` and answers with the guest path the agent should reference. Uploads never land in the workdir, so an attachment cannot become part of a commit or show in `git status`. `session_files::upload_path` is the single gate: it rejects escapes, empty and dot segments, backslashes, and everything the read path treats as sensitive; the body limit is `RIG_MAX_UPLOAD_BYTES` (default 25 MiB) and is raised per route. Reading needs `context`/`git`/`acp`, writing needs `upload`, so a token handed to a file viewer cannot deposit files. The session page's "Attach a file" control is the page-level caller: it uploads to `attachments/<timestamp>-<name>` and copies the guest path for pasting into the chat. The chat composer itself belongs to the `@slopkit/chat` element, so that is where a paperclip inside the composer would live.
- **Exec channel.** `GET /v1/sessions/{id}/exec/ws` runs one command inside the session root with plain pipes, no PTY: the first frame is `{"command":[…]}` (optional `env`), binary frames are stdin, `{"eof":true}` closes the command's stdin (without it a command reading stdin, such as Autobahn's agent upload, waits forever), output comes back tagged `0x01` stdout or `0x02` stderr, and `{"exit":N}` ends the stream. It exists for a transport, not a person: the editor proxy speaks it to run Autobahn's remote commands. It accepts any token that may enter the session (`ws::may_enter`): the administrative token, or one carrying `acp` that admits the session (bound to it, or bound to none), and for a JWT bound to none only a session it created, as on the ACP transport; prompting an agent already runs arbitrary commands.
- **Workdir kinds:** `host` (bind host path), `clone` (`url` + optional `ref` + optional `depth`), `persistent` (named dir under `$RIG_DATA_DIR/workdirs/<name>`; the name is one path segment, so empty, `.`, `..`, and separators are refused). Default if omitted: `{ kind: "persistent", name: "<session-id>" }`. A clone defaults to `--depth 1`; `depth: 0` (or `RIG_CLONE_DEPTH=0`) fetches the full history, which a reviewer needs to compute a merge base. CLI: one `--workdir kind:arg` flag (`host:PATH`, `clone:URL[#REF]`, `persistent:NAME`) plus `--clone-depth N`, shared by `rig run`, `rig session create` and `rig acp` (which refuses `host:`, because the editor's path is already the bind). `rig run` on a local runtime defaults to a host bind of cwd with cwd as the guest path (unless cwd sits under a reserved top-level directory such as `/tmp`); on a remote runtime it defaults to the same `persistent` `t3-<project>-<hash>` directory `rig acp` uses. Clone URLs and refs are argv for `git`, so the runtime rejects leading `-`, restricts transports to `http(s)`, `ssh`, `git`, `git+ssh`, `file` (or scp-like `[user@]host:path`), and passes `--` before positionals.
- **`rig shell <session>`** — runtime bash PTY (`bwrapEnterArgs` interactive `/bin/bash -i`) over `/v1/sessions/:id/shell/ws`. Same `--runtime` / `RIG_RUNTIME_URL` as attach. A shell takes the exec channel's authority (`ws::may_enter`), not the administrative token: for such a token `GET /v1/sessions` lists the sessions it may enter, and `GET /v1/sessions/{id}`, `/by-name/{name}`, `/{id}/shell` and `POST /{id}/resume` answer for those (another one is a 404), so `rig shell <session>` and `rig shell .` work with a runner or editor token. `--script` runs commands in that shell. Refused for `stopped` / `failed` / `suspended` sessions. `rig shell .` (or a path starting with `/`, `./` or `../`) opens the session working in that directory: its guest workdir, or the path its `host` workdir binds. Failed, recycled and unbound sessions are skipped, a live one wins over a stopped or archived one, a stopped/archived/suspended pick is resumed first, and several matches in the winning group are listed newest first (exit 2) instead of guessed. That is how a T3 thread terminal gets into the session behind it. Do not bwrap relay `/data` paths on the laptop.
- **`rig attach <session>`** — in a terminal, the harness's own terminal when `runtime.json` declares `tty` (`GET /v1/sessions/:id/tty/ws`, advertised as `tty` on the attach info); else stdin/stdout of the running agent process (process log ring for HTTP harnesses); else, with no agent process, the transcript followed read-only (`rig logs -f`). Disconnect does not kill the agent. `RIG_ATTACH_SHELL` is a debug escape hatch for `rig shell` only.
- **Enter helper:** `RIG_BWRAP` overrides the bubblewrap binary; otherwise `bwrap` on PATH is used. Layer processes (MCP, etc.) start inside the same root.
- **Workspace dev environment** (`rig-runtime-core/src/dev_env.rs`). When a session starts (`start_runtime`: create, resume, restart), a workdir with `devenv.nix`, `flake.nix`, `shell.nix` or `default.nix` (first match) is evaluated with `devenv print-dev-env --json` or `nix print-dev-env --json`, once per fingerprint of those files plus their locks and `.envrc` (`$RIG_DATA_DIR/dev-env/<fingerprint>.json`), so a changed lock re-evaluates at the next start. The evaluation runs in an eval sandbox (`dev_env::sandbox_argv`): `--clearenv`, the host's `/nix`, the workdir read-only, and empty tmpfs over `$RIG_DATA_DIR`, `/home`, `/root` and the runtime's `$HOME`, so it never sees another session's home, secrets or the runtime token. Egress is not narrowed to the substituters yet. The store paths the variables name are `nix copy`'d into `$RIG_DATA_DIR/store`. The record sits beside the home, never in it, because the agent can write the home: `sessions/<id>/dev-env.json` plus `dev-env-hook.sh` (the shellHook, devenv's `enterShell` included). `bwrap_enter_args` applies it to every process: the workspace's variables first, its `PATH` before the root's `/bin:/usr/bin`, then everything the runtime owns (`HOME`, `TMPDIR`, `XDG_*`, `TERM`, TLS, layer secrets, create-time env, `CI_*`). A bare agent command resolves to the root's `/bin/<name>`, so a devshell's own `opencode` never replaces the harness. The hook runs through `/bin/bash` from a read-only bind at `/tmp/.rig-dev-env-hook.sh`, with stdout sent to stderr and stdin untouched, so a stdio harness keeps a clean channel. `LD_PRELOAD`/`LD_AUDIT` are never taken from a workspace, and under secret-guard (`extra_args`) the hook is not run. A failed evaluation is a line in the process log; the session starts without the workspace's tools. Running an `.envrc` (direnv) is not implemented. That describes a runtime that is not root; a root runtime evaluates as a session process instead (below).
- **Session user, PID and IPC namespace** (`rig-runtime-core/src/session_ns.rs`). No session process runs as root or keeps a capability. Every one (services, harness, MCP, triggers, tty, exec, `rig shell`, SSH channels) starts as `/proc/self/exe __rig-sandbox enter [--uid U --gid G] [--ns …] -- bwrap …`: the runtime binary's helper mode (`session_ns::helper_main`, first thing in `rig-runtime`'s `main`, before tokio). When the runtime is root (the hosted pod), the helper clears supplementary groups and drops to the session user before it executes bwrap, so bwrap runs unprivileged in a user namespace it owns. Every session gets a uid of its own, gid the same, from `RIG_SESSION_UID_BASE` (default 2^31, never 0) on, `RIG_SESSION_UID_COUNT` of them (default 65536; a rootless container maps only about 65536 uids, so lower the base there). A root runtime refuses to start on a range it cannot use (`check_uid_range`): one that overflows, starts below 1000, contains the overflow id 65534, is not inside one line of `/proc/self/{uid,gid}_map`, or overlaps a user or group in `/etc/passwd` or `/etc/group`, or the owner uid or gid of the data dir (`session_ns::set_data_dir`, called in `main` before `uid_range`). `allocate_identity` keeps the allocation in `$RIG_DATA_DIR/session-uids.json` under a mutex, keyed by the session dir relative to the data dir (`sessions/<id>`, `trigger-homes/<uuid>`), or by the workdir when it is a shared one under the data dir (`workdirs/<name>`, which is also every default session's), so it survives restarts and sessions on one workdir share its owner. A full range reclaims the keys whose dirs are gone; `release_identity` hands a throwaway trigger home's uid back. Never derive the uid from a path's owner. A runtime that is not root (laptop, rig box) changes no uid. bwrap always gets `--cap-drop ALL`; it also sets `no_new_privs`. Processes on pipes get `--new-session`; PTY entries keep their terminal. `CapBnd` reads full inside: entering a user namespace with `setns` resets the bounding set and bwrap does not drop it again, which grants nothing under `no_new_privs` with no capability held. Each session has one **holder**: bwrap `--unshare-user --unshare-pid --unshare-ipc` whose command is the runtime binary, bound read-only at `/rig-hold`, running `__rig-sandbox hold`, which blocks on a pipe the runtime keeps open and is not dumpable. bwrap's init is PID 1 and reaps orphans. Entries join with `--userns <owner of the PID namespace> --userns2 <the holder's user namespace> --pidns …`. The helper checks the inode numbers the runtime recorded, so a reused PID cannot pass, and checks that the two user namespaces nest. bwrap's unprivileged setup makes two nested user namespaces: the outer maps the runtime user to 0 for the mounts, the inner maps the session user to itself. Joining only the outer would run commands as uid 0 of that namespace. bwrap has no flag to join an IPC namespace, so a root helper `setns`es into the holder's (recorded inode checked, descriptor closed again) before it drops root; joining needs `CAP_SYS_ADMIN` where the helper is. When it cannot (a runtime that is not root), the helper adds `--unshare-ipc` and the process gets one of its own, never the runtime's. bwrap does not close the namespace descriptors it joins with, so the command inherits the session's own user and PID namespace and the user namespace that owns them. It holds no capability in any of them, so `setns` with them fails, and `the_inherited_descriptors_are_only_the_sessions_own_namespaces` pins that. So execs of a session see each other (T3's `nohup t3 serve &` survives its exec) and nothing of the runtime or of other sessions. Services add `--unshare-pid`, a child namespace of the session's, so stopping one still kills its tree. Do not give the holder `--die-with-parent`: its PDEATHSIG fires when the spawning *thread* exits, and the runtime spawns from pool threads. The pipe closes when the runtime dies. `stop`, `park` and a failed create end the holder (`stop_session_namespace`), which kills everything left in the namespace, and so does a runtime restart. Without the helper (unit tests: `session_ns::enable_helper_at` points them at the built binary) or with a bwrap lacking `--userns`/`--pidns`, every process gets its own `--unshare-pid --unshare-ipc` instead: still isolated, but an exec's background processes end with it. **Ownership:** `own_session_files` (in `start_runtime`, after the secret files are written, and for every session in `recover`) chowns the home and the secret-guard socket at every start, and the nix overlay and a data-dir workdir when `sessions/<id>/.rig-owner` does not name the identity yet. That is how sessions an older root runtime created are migrated. The session can change its tree while the walk runs, so the walk never acts by path. It opens every component below the data dir with `O_NOFOLLOW` relative to its parent's descriptor (`open_beneath`), chowns what it opened through that descriptor (`O_PATH` plus `fchownat(fd, "", AT_EMPTY_PATH)`, so a link is chowned, never followed), and enters directories through it. It skips non-directories with more than one hard link, stops after 1,000,000 entries or 60 s (`WalkBudget`, logged; the next start goes on), and never leaves the filesystem it started on (forked homes and seeds are copied without hard links or owners first, so nothing keeps the source's uid). `grant_traverse` adds `o+x` on the data-dir path down to the bind sources the same way (`fchmod` on `O_NOFOLLOW` descriptors), because bwrap resolves them as the session user. `chown_tree_survives_a_concurrent_link_swap` swaps a directory with a link to an outside one (`RENAME_EXCHANGE`) during the walk; it fails if any open follows a link. `meta.json`, `root-path`, `dev-env*` and the marker stay the runtime's. **Trigger handlers** (`triggers/handler.rs`) never run on the host: they get the agent's secrets and a payload anyone can send. With a session they enter its sandbox. Without one (Slack's eyes reaction fires before the session exists), they run in a throwaway sandbox: the agent's session root (`Backend::resolve_root`, resolved as session create does), an empty home and workdir under `$RIG_DATA_DIR/trigger-homes/<uuid>/` that are owned by a session uid of its own and removed (and the uid released) afterwards, the materialized `triggers/` read-only at `~/triggers`, a holder of its own (`trigger-<uuid>`, so its own PID, IPC and, on a root runtime, firewalled network namespace), ended when the home is removed, and only the handler's secrets as env. If the sandbox cannot be built, the handler is skipped and `[rig-runtime] trigger handler skipped: <reason>` goes to the trigger log. **Dev-env eval on a root runtime** (`dev_env::prepare_session`, `session_eval_argv`): an impure expression reads what the evaluator can, and it writes the workspace's sources into the store it evaluates with. So on a root runtime the evaluation is a process of the session: `bwrap_enter_args` with the session's id (its uid, namespaces and network), its own `/nix/store` overlay (`nix_store`) and the store's `nix` (`nix_bin`), `--clearenv`, and no workspace environment (`no_workspace_env`). Tenant sources (`builtins.toFile`, `path:` copies, fetches) land only in that session's overlay upper (`sessions/<id>/nix/upper`), never in the shared `$RIG_DATA_DIR/store` or the pod's `/nix/store`. There is no nix daemon and no shared cache: the record (`sessions/<id>/dev-env.json`) is the session's alone, reused while the fingerprint matches. A session without a store overlay or without the store's `nix`, and a `devenv.nix` workspace (devenv is not in the session store), get no workspace environment on a root runtime, and the process log says why. What every session can still read is the shared lower store: the agent layers and closures pulled into `$RIG_DATA_DIR/store`, which other tenants' imports put there too. Never put a tenant's workspace source there. **Git on session repos** (`session_git::git_output`): the repository config is the session's (`core.fsmonitor`, filter drivers, `diff.external`, textconv all name programs), so git runs in a bwrap with no network, a cleared env, no capability, the store, `/usr`, `/bin`, `/lib*` and the workdir read-only, as the session user on a root runtime (callers pass `session_ns::session_identity`; without one a root runtime runs no git). Never add `safe.directory=*`, never run git on a session repo directly. `configured_programs_never_run_outside_the_sandbox` pins it. **File access by descriptor** (`beneath.rs`): every runtime read or write inside a session's home or workdir (the file route, uploads, file secrets, `context.json`, `services.json`, `acp-session.json`, home config reads, home copies and seeds, overlay snapshots and copies, removal) goes through `beneath::Root`: `openat2` with `RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS` (plus `RESOLVE_NO_SYMLINKS` for writes), falling back to an `O_NOFOLLOW` component walk without `openat2`. Writes create a partial file `O_EXCL|O_NOFOLLOW`, `fchown` it to the home's owner and `renameat` it into place. Copies keep links as links, split hard links and set no owner. Home config reads may follow a final link only into `/nix/store`. Do not add a path-based `std::fs` call on a session path, and no `cp`, `chmod -R` or `chown -R` subprocess. `a_link_swapped_in_during_a_read_never_reads_outside` races a swapper against the file route. **secretGuard privileged processes** get no session namespace (`SecretGuardBwrap::session_ns`): their own PID and IPC namespace outside the session's, so no other process of the session sees their `/proc` entries or signals them. They join the session's network only (`net_session`), and they get no workspace environment (`no_workspace_env`: no dev-env variables, `PATH` or shellHook, so no `NODE_OPTIONS`, `BASH_ENV` or `LD_LIBRARY_PATH` from the agent). They still run as the session user on its files, because they work on them. `secretGuard.json` is read from the materialized layer (`ApplySecretGuardOpts::layer_root`), never from the home the agent writes; a root runtime without a layer root refuses a `secretGuard.json` in the home. The guard itself cannot hide reals from the agent: every guarded process fetches the real↔fake map from `/run/secretGuard.sock`, so the agent can too. **Environment:** bwrap is not replaced by the command. With `--unshare-pid` it stays in the sandbox as PID 1 with the environment it was started with (`--clearenv` cleans only the command), readable as `/proc/1/environ` by the session user. So every spawn of a sandbox (`ws::spawn_piped`, the PTY's `CommandBuilder`, services, harness, MCP, triggers, the holder, the dev-env eval) starts it with `env_clear()`, the helper clears its own before it executes bwrap, and `main` calls `session_ns::scrub_process_env(rig_core::core::env::kept_in_process)` right after the config is read, before tokio starts a thread. It copies the whole environment into memory (`rig_core::core::env::capture`), then removes every variable outside a small allowlist (`PATH`, `HOME`, locale, TLS, proxy, `XDG_*`, `NIX_*` and `RIG_*`/`KIT_*` settings whose names do not look like a token, secret, password, key or credential) and zeroes its original bytes, which `/proc/<pid>/environ` keeps showing after a plain `remove_var`. Read the environment with `rig_core::core::env::var`/`var_os`, never `std::env::var`: they fall back to the snapshot, which is how SecretSpec's `env` provider still gets the values sessions need. `RIG_BWRAP_KEEP_ENV=1` turns the clearing off for debugging on a runtime that is not root; a root runtime refuses it, and refuses to start bwrap without the helper (`session_ns::wrap` errors). New spawn sites must clear the env too; `a_service_sees_no_runtime_secret_in_any_environ` plants the token and scans every `/proc/*/environ`. **Host workdirs:** on a root runtime the session user owns nothing outside the data dir, so `host_workdir_refusal` lets only the administrative caller create a session on a `host` workdir: `create_session` (403), ACP `session/new` (its default is a host workdir at the client's `cwd` when that exists here) and a trigger's `workdirHost` (bearer must be administrative). **Network** (`session_net.rs`): on a root runtime every holder gets `--unshare-net`, and every process of the session joins that namespace (the helper's `--net`, `setns` as root before it drops). A process with no session gets `--unshare-net` alone. `Link::attach` connects it before any session process runs: an nft ruleset loaded through the helper's `net-exec` (accept `lo`, DNS to the pod's `/etc/resolv.conf` nameservers, the operator's `RIG_SESSION_NET_ALLOW` CIDRs; reject loopback, private, CGNAT, link-local (the metadata service), multicast and reserved ranges and their IPv6 equivalents), then `pasta` with no port forwarded either way (`-t none -u none -T none -U none`), `--no-map-gw` and `--no-netns-quit`. The session holds no capability over its namespace, so it cannot change the firewall. The runtime reaches a session's servers only from inside its namespace: `session_net::connect` (a fresh thread `setns`es, connects and ends) for SSH `direct-tcpip` and `ready.tcp`, and `session_net::Relay` (a loopback port in the pod that only the runtime can reach) for HTTP work. A root runtime without `pasta` or `nft` starts no session. A runtime that is not root shares its network, as before.
**Session-controlled reads:** a FIFO, device or link in a home or workdir must never block or redirect a root read. `beneath::read_home_text`/`Root::read_file` open with `O_NONBLOCK` and refuse anything but a regular file: secret files, the trigger catalogs, prompt templates, the dev-env fingerprint and the home copies all use them (`a_fifo_in_the_home_neither_blocks_nor_is_read`).
**Layer secrets** (`session_secrets`, `harness_runner::session_secrets_for_root`): a session's secrets come from the materialized layer's `secretspec.toml` (`materialize_path`), never from the home, and its dotenv provider reads only `<layer>/.env` (no cwd fallback). The `env` provider admits only the names `RIG_AGENT_RUNTIME_SECRETS` lists for the agent (`agent=A,B;*=C`); unset, a root runtime admits none and one that is not root admits all. Webhook provider secrets and trigger handlers take the same path.
**Persistent workdirs** (`workdir_claims.rs`): `$RIG_DATA_DIR/workdir-owners.json` records who opened each name first (`Token::tenant`: `jwt:<jti>`, `token:<id>`, `session:<id>`, or `agent:<agent>` for a webhook without a bearer). Anyone else gets 403 (session create, ACP `session/new`, webhooks). The administrative token reaches every name, and an existing directory with no claim is the operator's alone. A token transfer moves its claims.
- **Environment isolation:** `bwrapEnterArgs` passes `--clearenv` by default, so `rig shell`, attach and session processes see only `HOME`, `PATH`, `TERM` and explicitly declared variables (MCP `env` arrives via `--setenv`) — host tokens and agent sockets never cross into the session. `RIG_BWRAP_KEEP_ENV=1` keeps the host environment for debugging.
- **Layer processes:** MCP servers spawn detached inside the session root. A server that exits non-zero is logged (`[rig-runtime] MCP server '<name>' … exited with code N`) and dropped — it never fails an already-created session. Nothing watches a process, but work delivery restarts the session runtime: `enqueue_turn` and `run_turn_and_wait` call `ensure_session_runtime`, which calls `Backend::ensure_started` when neither a session process nor an agent process is registered (`start_runtime` → MCP + services, then the turn runs under `running` and settles the session back to `idle`). `ensure_started` accepts any live status and never stops a running session; it only fills the gap a redeploy or crash left. That restart keeps the harness conversation: an ACP work service reconnects with `initialize` + `session/load` for the id in `acp-session.json`, and only falls back to `session/new` when the harness cannot load. A session whose MCP servers are still registered is left alone, and that turn fails for want of a live ACP peer.
- **Durable turn replay (HTTP work services):** every HTTP work turn carries a stable `idempotencyKey` and the runtime persists a `pendingTurn` (`key`, `work`, optional `receipt`) on the session record before delivery. The service may stream `{"receipt": …}` early. The runtime only replays when the service advertises `services.json` `work.replay = true` (the flue layer sets it), so a new runtime with an older image keeps the old no-replay behavior instead of duplicating a submission. A re-delivery after a restart re-sends the same key: Flue derives the same submission id from it, so `read()` re-attaches to the admitted submission instead of running a duplicate. So the transcript holds that turn once, an update frame may carry a `cursor` (the flue service sends Flue's chunk position): the runtime saves the last one on `pendingTurn.cursor` (at most once a second while streaming, exactly when the transport drops) and sends it as `after` on the re-delivery, and the service skips what came before it. `pendingTurn.started` records that the prompt is already in the transcript, so a re-delivery does not record it again. A service that sends no cursor, or ignores `after`, keeps the old behavior. `run_and_settle` clears `pendingTurn` when the service settles and keeps it when the transport dropped (`transient`), and boot recovery plus the next work delivery replay it. This is the HTTP counterpart to the ACP `session/load` resume above: both keep a turn alive across a restart, one by re-attaching on the service, the other by reloading the harness conversation.
- **Work turn budgets (two clocks, not one deadline).** `RIG_SERVICE_WORK_TIMEOUT_MS` (default 10 min) is how long a work POST may take to answer with response headers, and the total budget for one ACP prompt. The Flue service writes its headers before it awaits settlement, so a long turn never spends that budget. `RIG_SERVICE_WORK_IDLE_TIMEOUT_MS` (default 30 min) is how long a streamed turn may stay silent between frames: silence is the only thing worth failing a long turn for. A stall or a broken stream settles the turn as `transient` and its `output` names the cause and the chunk count (`… stalled: no frame for 1800000ms after 12 chunk(s)`, `… the stream broke after 3 chunk(s): <transport error>`), so a deadline never reads like a malformed body again. Do not fold the two back into one `ClientBuilder::timeout`: that was a total deadline over the response body, and it cut every Flue turn longer than 10 minutes with `work POST returned an unreadable body`.
- **Shutdown:** `SIGTERM`/`SIGINT` drains turns before processes. The registry sets `draining`, so `enqueue_turn`/`run_turn_and_wait` refuse new work (triggers answer `503`, the web form says the runtime is restarting), then waits up to `RIG_SHUTDOWN_TURN_GRACE_MS` (default `60000`) for no session to be `running`, then SIGTERMs session services and MCP servers and gives them `RIG_SHUTDOWN_GRACE_MS` (default `25000`) before `SIGKILL`. `turn_grace + service_grace` must stay below the pod's `terminationGracePeriodSeconds` (`deploy.nix` sets 120 s). A turn that outlives the budget is replayed (`pendingTurn`) or resumes its harness conversation, so the drain is a courtesy, not the durable guarantee.
- **Harness conversation survives a restart:** the session home keeps `acp-session.json` (`{ service, sessionId }`). `connect_acp_work` asks the harness to `session/load` that id when it advertises `agentCapabilities.loadSession`, and falls back to `session/new`; without it an ACP harness started a fresh conversation after every redeploy.
- **Root packages:** every agent flake exposes a `root` package (`lib.sessionRootAgent`), re-exported by the umbrella flake as `agents-<name>-root`. The runtime `nix` backend builds `agents-<name>` and `agents-<name>-root` for any agent, so a missing `root` output breaks session create for that agent. `rig agent build` builds both packages, so one build validates the whole image. The root is a `buildEnv` tree, not a full FHS root: it links packages under `/bin` and mirrors each `/bin` entry under `/usr/bin` with a relative symlink, so a script's `#!/usr/bin/env bash` or `#!/usr/bin/python3` resolves inside the session. `roots-behavior` checks that `/usr/bin/env` resolves to the root's own `/bin/env`.

Spec: [`docs/superpowers/specs/2026-08-31-kit-shell-session-root-design.md`](./docs/superpowers/specs/2026-08-31-kit-shell-session-root-design.md).
Root devenv must not reintroduce agent profiles — [`2026-09-01-root-devenv-dx-only-adr.md`](./docs/adr/2026-09-01-root-devenv-dx-only-adr.md).

### Auth & transport

- All runtime API and attach/ACP endpoints: **TLS (SSL) required**.
- Auth: **API token** (Bearer / basic token header) is enough for v1. No OIDC requirement in v1.
- **One token model.** `rig_runtime_core::tokens` holds every credential the runtime issues: the administrative secret from config, reusable scoped tokens, and one-time tickets. One `validate`, one `redeem`, one revocation rule. Scopes are `acp`, `context`, `git`, `upload`, `session:create`, `web`, `store:write`, `secrets:write`, `tokens:mint`, and `*` (administrative only: the session-token mint endpoint refuses to issue it; only an administrator's device approval grants it). Long-lived tokens (a device login, a redeemed connect ticket) are **durable**: `mint_durable` keeps them in `$RIG_DATA_DIR/runner/tokens.json` (mode 0600) keyed by the secret's SHA-256, so they survive a restart and the file holds no usable credential. `GET /v1/tokens` lists them, `DELETE /v1/tokens/{id}` (id = a hex prefix of the hash) revokes one; any token, opaque or JWT, also revokes itself by its own id (16 hex characters or more), which is how `rig runner rm` revokes its login without asking for a `jti`.
- **JWT tokens** (`rig_runtime_core::jwt`, `token_bags`; [ADR](./docs/adr/2026-12-19-jwt-tokens-secret-bags-adr.md)) sit next to opaque ones and validate through the same `TokenStore::validate`. A JWT is `rigjwt1.<kid>.<base64url(age(EdDSA signature ‖ claims))>`: claims (`sub`, `jti`, `iat`, `exp`, `scopes`, `sid`, `parent`, `agents`, `bagIdentity`) signed with the runner's ed25519 key and sealed with age to the same key, so only the issuing runner reads one. Each JWT owns a **secret bag**: `runner/tokens/<jti>.json` keeps the bag's age recipient and one ciphertext per secret name; the private key travels only in the token, so a copy of the data directory opens no bag. `runner/revoked.json` is the `jti` denylist; validation checks the token and every ancestor, so revoking cascades. `POST /v1/tokens` mints (admin, or `tokens:mint` for a child no wider than its parent in scopes, agents, expiry and session, starting with a re-encrypted copy of its bag; the admin may pass `replaces: <old token>`, which copies the old token's bag and SSH keys, revokes it and moves its sessions to the new `jti` without retiring them, answering `replaced: { id, sessions, retired }`, `retired` being the sessions of the old token's descendants); `GET /v1/tokens[/{jti}]` shows metadata and secret **names**; `PUT`/`DELETE /v1/tokens/{jti}/secrets/{name}` write a bag (admin, or `secrets:write` on self or a descendant); `DELETE /v1/tokens/{jti}` revokes with descendants. No route returns a value. CLI: `rig token mint|list|show|revoke`, `rig token secrets set|unset` (value from stdin or `--from-file`, never argv). A JWT's `agents` list is enforced by `POST /v1/sessions` and by ACP: on `/v1/acp` a token bound to no session (bearer on the upgrade, as `rig acp` sends it) with `acp` creates sessions when it holds `session:create`, sees and binds only the agents it admits in `_rig/agents` and the `model` option, reaches only the sessions it created (others answer as unknown), and its bag goes into the sessions it creates (an unbound one keeps it until the bind). The HTTP (POST) transport of `/v1/acp` takes the same tokens under the same rules (bearer, cookie or query), each token served by its own cached ACP router (`acp_transport::HttpRouters`) so its connection ids are its own. The web start form takes a cookie holding the administrative token or a token with `web` and `session:create` (agents and bag applied; prompting and stopping stay administrative). Revoking a token **stops and archives** every session it and its descendants created and drops their bag copy (`SessionRegistry::retire`; unbound ones are deleted); the answer lists them as `sessions`.
- **Device login** (RFC 8628) is how `rig runner add` gets a token: `POST /v1/device/authorize` (public, at most 64 pending) → user code; an administrator approves it on the web page `/device` (admin cookie, `SameSite=Lax`, an `Origin` check, and the page names the client that asked); `POST /v1/device/token` polls with the device code and receives the durable token plus the runner's `/.well-known/rig`. Nobody approves a scope they do not hold. Routes ask for a scope and a session instead of comparing secrets; `POST /v1/sessions` accepts `session:create` as well as the administrative token, and a session-bound token never creates sessions. Do not add a second credential path; add a scope.
- **Connect tickets** (`POST /v1/connect-tickets`, redeemed by `POST /v1/connect-tickets/redeem` with the ticket alone) are the only credential that may travel in a URL: one use, 15 minutes, redeeming into a 30-day token with `session:create`, `acp`, `context`, `git`, `upload`. Never put the administrative token in a link.
- **Who reaches a session** is `Token::reaches_session`, the one ownership rule for HTTP routes (`require_bearer`'s enter routes, the session data routes), WebSockets (`ws::may_enter`), the SSH server and ACP: the administrative token every session, a session-bound token its session, a JWT bound to none the sessions whose `tokenJti` it is, any other token bound to none (a connect link, a non-administrative runner login) the sessions whose `creatorToken` is its id (set at create by `Token::creator_token`) or whose `handedTo` lists it (`POST /v1/connect-tickets { "session" }`, what a session page's "Connect an editor" sends, hands that session to the token the ticket redeems into, so its pinned `rig acp --session` works). Scopes then decide what it may do there. Change ownership there, nowhere else.

### Runner identity and the runner book

- **Identity.** A runtime's first start writes one ed25519 key, `$RIG_DATA_DIR/runner/identity` (OpenSSH format, mode 0600, `rig_core::runner::RunnerIdentity`). It is the runner's `did:key:z6Mk…`, the `ssh-ed25519` age recipient behind `--to @runner`, and the future SSH host key. `GET /.well-known/rig` (public) answers `{ v: "rig1", did, sshPublicKey, service, version, https? }`; `RIG_PUBLIC_URL` sets `https`. `did_ssh_public_key` turns a DID back into the recipient, so a client that pinned only the DID can encrypt to it.
- **Env at rest.** `SessionStore` seals a record's create-time `env` to that key as `envSealed` (base64 age) in `record_json` and opens it on read. A data directory copied without `runner/identity` keeps its sessions, with an empty env and a log line.
- **Sealed imports.** `POST /v1/sessions/import` with `Content-Type: application/vnd.oci.image.layout.v1+tar` takes a sealed overlay and opens it with the runner key; plain parts (the default) come from a CLI that decrypted them. `rig run x.rig@prod` sends it sealed only when none of the user's keys opens it (`overlay::can_open` reads one age header).
- **The book** is `$XDG_CONFIG_HOME/rig/runners.toml` (mode 0600): `default = "…"` and `[runners.<name>] url, did, token`. `runtimes.json` and `rig runtime login|switch|list` are gone: `rig runner add <name> <url|host> [--token T] [--default]` pins the DID from `/.well-known/rig` and runs the device login (or checks `--token`), `ls`, `rm [--keep-token]`, `default`, `show` (exit 1 when the presented DID differs from the pinned one). A pinned DID that changes is refused at `add` (trust on first use, like `known_hosts`). `local` is reserved for the background runtime. The DID is checked at `add`/`show`, never on the hot path, so a run pays no extra round trip.
- **Resolving `@runner`.** `RIG_RUNNER_<NAME>` (+ `_TOKEN`) first, so CI needs no book, then the book. An unknown name or hostname in a terminal asks for the URL (or to log in to the host) and continues; without a terminal it exits `2` naming `rig runner add <name> <url>`. A word that reads as a tag (`latest`, `v2`) keeps the `name:tag` hint instead. `@did:key:…` resolves through the book. `supervisor::background` probes a localhost URL only when `RIG_RUNTIME_URL` overrides it, so a saved localhost runner never stands in for the background runtime.

### SSH runners

- **One connector.** A runner URL `ssh://[user@]host[:port]` (or `@[me@box]`, `rig runner add box me@box`) becomes a loopback HTTP endpoint (`rig-cli/src/runtime/ssh.rs`): each HTTP connection is one `ssh` process, so every command, WebSocket and upload runs unchanged. The first use starts a `ControlMaster` itself (`-N -f`, every descriptor on `/dev/null`) and each connection uses it with `ControlMaster=no`: a master that persists from a connection keeps the stderr it started with, and any pipeline reading rig's stderr hung on it for the persist minute. Bytes move with `pump`, never `io::copy`: between two descriptors `io::copy` takes Linux's splice path and holds a request in the pipe until the writer closes. `RIG_SSH` replaces the `ssh` binary; `LogLevel=ERROR` keeps per-connection warnings off every command. A page link would point at the closed tunnel, so a session summary over SSH prints none and mints no login ticket.
- **Two server sides, probed in order.** The built-in server first (`ssh -s host rig-api`), then the host's sshd running `rig runner dial-stdio` (`RIG_REMOTE_RIG` names the far `rig`). `dial-stdio` bridges stdio to the runtime's Unix socket (`runtime_socket_path`: `RIG_RUNTIME_SOCKET`, else `$RIG_DATA_DIR/runtime.sock`, or `$XDG_RUNTIME_DIR/rig-runtime-<hash>.sock` past the 108-byte limit), starting the background runtime when none listens. The socket is 0600 and injects the administrative token: owning the socket is the credential, as owning the host account is over sshd.
- **The built-in server** (`runtime-rs/crates/rig-runtime/src/ssh_server.rs`, opt-in `RIG_SSH_LISTEN=host:port`, advertised as well-known `ssh`: `RIG_SSH_PUBLIC`, else the listen port on `RIG_PUBLIC_URL`'s host) uses the runner identity as host key, so it is the key the DID names. Only public-key login: a key logs in as the durable token it is bound to (`POST /v1/ssh-keys { key, label? }` with that token; `DurableEntry.sshKeys`), so revoking the token revokes the key, and the administrative secret mints a durable `*` entry to hold one. `rig runner add` uploads `RIG_SSH_KEY` or the first `~/.ssh/id_{ed25519,ecdsa,rsa}.pub` when the runner advertises `ssh`. The `rig-api` subsystem is the router over hyper with an in-memory token of the key's scopes in every request (cookies stripped), revoked when the connection drops; it ignores the username, because `ssh -s host rig-api` sends the local account's. Every other channel is addressed by the username: a session id or name (an `unbound` one has no root and does not count), else an agent of the runner's ACP catalog (`acp_catalog`, what the editor's model picker offers), which gets a session named after it as `rig run <agent>` would, under ACP `session/new`'s rules: `session:create` and `acp` (or the administrative token), the token's `agents` claim, and its bag (`TokenStore::creation_bag`: binding a key to a JWT seals the JWT's bag key to the runner key in its record, `sshBagKey`, so the key logs in with the grant and the bag key and the session gets the bag at once; entering one of the JWT's sessions reseals it; a key bound before that logs in without it until it is bound again). `rig` or no name addresses the runner and an unknown name gets usage, both exit `2`; a session the key's token cannot reach (`Token::reaches_session`) reads as unknown, as over ACP. `exec` runs `$SHELL -c <command>` in the session root (`ws::enter_session`, the `/exec/ws` entry: cleared env plus `SHELL`, `RIG_SESSION_*`, the client's `LANG`/`LC_*`, `TERM` with a PTY) with stdin, stdout, stderr and the exit status; with `pty-req` it runs under a PTY. `shell` with `pty-req` is the `rig shell` bash (`--noprofile --norc -i`), resized on `window-change`; without one it is `bash -s` reading stdin. `direct-tcpip` connects to loopback destinations only (`127.0.0.0/8`, `::1`, `localhost`), inside the named session's network namespace on a root runtime (`session_net::connect`), so it is that session's loopback; only the administrative token with no session named reaches the runtime's own. exec, shell and a forward all take `ws::may_enter` on the named session, the WebSocket rule (a forward because a command there reaches the same loopback; with `rig`, only the administrative token forwards). The `rig-api` subsystem carries the whole grant (`TokenStore::mint_grant`: scopes, `agents`, the JWT's `jti` or the opaque token's id and so its sessions, the bag key when the binding kept one). A `creating` session is waited for, a recycled one starts over under its id (`renew_recycled`, as ACP `session/load`), stopped, suspended and archived ones are resumed, each with a line on stderr; failed ones are refused (exit `1`). Refusals print `rig: …` on stderr. The OpenSSH client works as T3's desktop launcher drives it (`sh -c` wrapper with the script on stdin, `$SHELL -l`, `-L` direct or through a ControlMaster): see the [box spec](./docs/superpowers/specs/2026-12-19-rig-box-design.md#rig-ssh-server-channels-optional-track). No `sftp`, `scp`, `-R`, agent or X11 forwarding.
- **Pinned to russh 0.54.** russh ≥ 0.55 needs `ml-kem` 0.3, `age` 0.12 needs 0.2, and both resolve the same `kem` 0.3 slot, so the lock pins `kem = 0.3.0-pre.0`. 0.54 offers no post-quantum key exchange; OpenSSH warns about it (hidden by `LogLevel=ERROR`). Moving up waits on `age`.

### Harness surfaces: TTY and web

An agent implementation may expose:

- **`tty`** — interactive harness terminal (primary for `rig attach`).
- **`web`** — browser UI for the harness/session.

**`tty` is a layer option.** `tty = { command; service ? null; env ? {}; }` (`modules/agent/tty.nix`); the last compose entry that declares one wins and the agent's own `tty` replaces it. Materialize writes the winner to `runtime.json` `tty`; an agent without one has no key. `GET /v1/sessions/{id}/tty/ws` (the shell's authority) runs `command` under a PTY in the session root, `./` resolved against the home, with the harness env (layer secrets, create-time env, the context→env map), then the env of `service` as the runtime rebound it in `services.json`, then `env`. The secret guard sees it as the harness (`harness:opencode` for the OpenCode TUI). The `opencode` layer declares `harness/opencode/tty.sh`: `opencode --standalone`, with `--session <fork>` once the conversation in acp-session.json is stored. OpenCode 2.x has no `attach`, and the server `opencode acp` runs is private (random port and password), so the TUI runs its own private server on the same session store (`~/.local/share/opencode`) and opens a fork of that conversation (`opencode api --standalone POST /api/session/<id>/fork`): it shows the history up to the attach, and what you type there stays in the fork, because two servers running turns in one session would race. A turn the ACP service finishes later does not appear in an open TUI; attach again for a fresh fork. `rig attach` and a promptless `rig run` in a terminal use it; without one, `rig run` opens its line chat. The `claude-code` layer declares `harness/claude/tty.sh`: plain `claude`, or `claude --resume <acp-session.json id> --fork-session` once that conversation has a transcript (Claude Code has no attach to a running process, and the fork keeps the TUI from writing the transcript the ACP service writes). The `codex` layer's `harness/codex/tty.sh` runs the `codex` TUI in the workdir on the same `~/.codex`, but as a separate conversation: Codex cannot attach to the ACP session the service drives. Flue has none (the line chat goes through the runtime's turn queue, which a second client would bypass).

Both should be possible. **Roadmap (not v1):** when only web is running, TTY attach shows the web URL; when only TTY is available, the web surface shows a **web shell**. v1 may ship whichever surface the agent provides without the cross-fallback.

### Warm vs cold

- **Public / global templates:** start **cold** (no shared warm RAM snapshot of untrusted globals).
- After an agent is started with its initial config, the runtime **may warm** that session (and policy-allowed derivatives) — e.g. snapshot after boot+config for faster resume.

### Registry addressing

- Artifacts may carry **any tags**.
- Prefer **`name:latest`** as the default moving tag; content digests (`name#sha256:…`) remain the source of truth for pulls when pinned.
- A requested tag is **authoritative**. `rig publish …:v1` publishes and probes `:v1` only — it never mirrors to `:latest`. Move the moving tag with `--tag latest` (`--all` writes every requested tag and treats the first as the primary ref).

## Runtime deployment

### Can the runtime run in a container?

**Yes, with limits:**

- **API / control plane only** (schedule, session metadata, auth): fine as a normal container.
- **Runtime that launches Firecracker**: needs a **privileged** (or carefully capped) container on a **KVM host**: `/dev/kvm`, NET_ADMIN (TAP), cgroup access — same as E2B-style orchestrators. Often run as a **host systemd service** or privileged DaemonSet instead of a vanilla Deployment.
- Firecracker **cannot** nest inside another Firecracker guest (no `/dev/kvm` in guest by design).

### Firecracker on Kubernetes?

Not a single “turn on Firecracker” core module. Practical paths:

1. **Our runtime on KVM nodes** (privileged pod / static pods / bare metal agents) — we own lifecycle + snapshots (preferred for durable suspend).
2. **Kata Containers (`kata-fc`)** — K8s RuntimeClass; Firecracker as VMM behind container UX; good isolation, **not** the same as our first-class snapshot API unless we integrate carefully.
3. **firecracker-containerd** — containerd → Firecracker; more plumbing, still not “stock kubelet feature.”

### Fallback: OCI containers (no memory resume)

**Roadmap (unlocked):** optional backend `container` — Docker/Podman/stock K8s pods.
Easy on clusters without KVM; **must not** claim Firecracker-style RAM suspend. See `docs/superpowers/roadmap.md`.

### Kubernetes + Firecracker

**Roadmap (unlocked):** no stock kubelet Firecracker flag. Options to evaluate later:
(1) runtime on KVM nodes, (2) Kata `kata-fc`, (3) firecracker-containerd.
Details in `docs/superpowers/roadmap.md`.

## Remote `rig attach`

`rig attach <name|id>` must work from a **remote machine**, not only localhost.

- Runtime exposes an authenticated **attach endpoint** (WebSocket) that relays stdin/stdout of the session’s agent process (process logs for HTTP harnesses). `rig shell` uses a separate **shell** WebSocket PTY (`/bin/bash -i` inside the session root via bwrap on the `nix` backend).
- CLI: `rig attach review-mr-42 --runtime https://workers.example.com` (API token over TLS).
- ACP remains the structured stream for editors/CI; attach remains the **interactive harness** path (TTY; web per agent — see Sessions).

## Terminal runs (`rig run`, `rig logs`, `rig session prompt`)

`rig run <address> [prompt…]` is the one command. The address follows the
[image refs and addresses](#nix-builds--do-not-reimplement-in-typescript) grammar; `@runner`
picks the runtime (a saved name, `local`, a hostname, `@[https://…]`, `@[me@box]` /
`@[ssh://…]` (see [SSH runners](#ssh-runners)), or a pinned `did:key`) and conflicts with `--runtime`.

- **Reuse, resume, create.** The target session is the address's `/session`, else `--name`,
  else the image's artifact name (`deepwriter`). A live session (`creating`/`running`/`idle`)
  is reused; `stopped`/`suspended`/`archived` is resumed first; `failed` is refused with a
  pointer to `--new`. `--new` sends no name, so the runtime picks the next free suffix.
  `--workdir` applies to new sessions only and warns otherwise.
- **Modes.** A prompt argument, or piped stdin, runs one headless turn. A terminal without a
  prompt attaches the agent's `tty` when it declares one, else opens a line chat (`Ctrl-C`
  cancels a turn; `Ctrl-C`/`Ctrl-D` at the prompt leaves the session running). `-d` prints the session summary
  and runs no turn.
- **Output.** `rig-cli/src/render/` is the one renderer: assistant text on stdout, the
  replayed user prompt, thoughts and tool calls on stderr (dimmed on a colour terminal), so
  `rig run x "…" > out.md` captures only the reply. `--json` prints each ACP update object
  as a line, then `{"result":{"stopReason","session"}}` or `{"error":{"message","session"}}`.
- **Exit codes.** `0` turn done, `1` failed, `2` usage (bad address, unknown runner,
  conflicting flags — an unknown `name@word` runner suggests `name:word`), `130` cancelled.
- **Turn transport.** `POST /v1/sessions/{id}/prompt` with `{ prompt }` streams the turn as
  NDJSON: `{"update":…}` per update stamped with this turn's id, then one
  `{"result":{stopReason,turnId}}` or `{"error":{message,turnId}}`. It accepts
  `creating`/`running`/`idle`/`archived` sessions (a `creating` one waits for the create to
  settle) and answers `409` otherwise. Closing the response cancels the turn exactly like ACP
  `session/cancel` (`cancel_acp_work` + clearing the active turn). The bulk `POST /acp`
  JSON-RPC route stays; editors keep `/v1/acp`.
- **Local catalog agents.** `POST /v1/sessions` takes `workspace`, the CLI's project root,
  persisted on the record. When set, the `nix` backend builds the agent from that directory
  (it must be absolute and hold `flake.nix`) instead of the runtime's cwd, and treats a bare
  name as a catalog agent even outside a git root. A remote runner cannot build from this
  checkout, so `rig run <workspace-agent>@runner` builds here and pushes the closure (below).
- **Closure push.** `POST /v1/store/missing { paths }` answers which store paths
  `$RIG_DATA_DIR/store` lacks; `POST /v1/images` takes an image file and imports it with
  `oci::import::import_partial_archive`: the archive may omit layers (`ArchiveContents::omit`)
  only for paths the store already holds, every other layer is decoded and checked against its
  NAR hash, and the card goes into the runner's inventory. Both want `store:write` (or the
  administrative token) on a token bound to no session. `rig run` encodes the workspace agent
  (`image_file::prepare`), sends only the missing layers with a byte counter on a terminal, and
  creates the session as `name#sha256:…`; a second run sends no layer. `rig run ./x.rig@runner`
  sends the whole file and the runner reads past what it has. A remote runner resolves a
  workspace agent's secrets from its own environment, so the local required-secret check only
  runs for a local runtime.
- **Workdir sync on a remote run.** A session whose workdir is this directory's
  `persistent:t3-<project>-<hash>` (what `rig run` creates remotely) is kept in step by
  `rig-cli/src/sync/` (`RunSync`): one `autobahn sync --mode two-way-conflict <cwd>
  rig-<id>:<host workdir>` before the first turn, before each chat turn, and when the run ends,
  through the same `acp-rsh` shim the editor proxy uses. It writes no Autobahn configuration;
  `rig acp` keeps its `rig-<label>` group and `autobahn watch`. A session that keeps its files
  elsewhere, or a missing `autobahn`, is one stderr line and the run carries on. Autobahn
  installs its own executable as the remote agent, so a dynamically linked (nix-built) Autobahn
  cannot start inside a session root that lacks its loader: use a static build until the root
  carries one.
- **`rig logs <session> [-f] [--process]`** reads `/logs/ws`: the backlog through the same
  renderer, then live frames with `-f`. `--json` prints the frames.
- **`rig session prompt <session> [text…]`** resumes a resumable session and delivers one
  turn with the same output and exit codes.

## Editors drive agents over ACP (`rig acp`)

An ACP editor (T3 Code, Zed, anything else) launches the agent as a child and speaks newline-delimited JSON-RPC over its stdio. `rig acp` is that agent: it relays frames to the runtime's `/v1/acp` WebSocket, so the runtime stays the session owner and rig agents keep their composition, secrets, and sandbox.

- **Relay, do not translate.** Frames cross unchanged except for request ids the runtime sends to the client (permission prompts today, more later): those are renumbered with a `rig-relay-` prefix so they cannot collide with an id the editor chose, and the answer is translated back with its original JSON type. Only `initialize` is answered locally (protocol v1, `loadSession`, `promptCapabilities.image`, `sessionCapabilities.list` and `.close`, `agentInfo` naming the agent), and a pinned replay's `session/load` is issued by the proxy and its answer swallowed. Methods the runtime does not implement fail there, in its own words.
- **The runtime creates sessions.** `session/new` carries `_meta.rig = { agent?, backend?, workdir? }` and `cwd`. With an agent (`rig acp --agent <name>`) the session is bound at once and its `model` option offers that agent only. Without one the session is **unbound** (status `unbound`): a row with no files and no processes, which the reaper deletes after `RIG_UNBOUND_SESSION_TTL_MS` (default 10 minutes) unless an agent is picked. A session never falls back to a default agent: a prompt on an unbound session is an error that names the catalog. `cwd` becomes the guest workdir; a `cwd` that does not exist on the runtime host is refused with a pointer to `_meta.rig.workdir` instead of silently creating an empty directory. `session/new` answers as soon as the `creating` record exists, so a thread start never waits for an image pull or build; the first prompt waits for the create to settle and reports its failure, and the paths arrive afterwards as an `_rig/session_fs` notification. `RIG_DEFAULT_AGENT` is gone.
- **Agents are the session's models** ([ADR](./docs/adr/2026-12-19-agents-as-acp-models-adr.md)). Every `session/new` and `session/load` answer carries one `configOptions` select (`id` and `category` `model`) plus the same values as `models` (`SessionModelState`, which the schema crate no longer types, so those two answers are raw JSON). The catalog is the runner config's `[acp] agents` list (read on every call, listed verbatim), else every agent in the runner's inventory (`rig pull`, `rig add`). An agent whose harness reports models of its own (a `model` select or `models` in its `session/new` answer) also gets `<agent> · <model>` values; the runtime learns them when a session of that agent connects to its harness and keeps them per agent in `$RIG_DATA_DIR/acp-models.json`. `_rig/agents` lists the catalog without a session. An unbound session reports `currentValue: ""` on purpose: T3 Code skips `session/set_config_option` when the value already matches, and its probe only tries models when one is current, so a probe never starts an agent. `session/set_config_option` (`configId: "model"`) and `session/set_model` bind: an unbound session is created with the picked agent (same id, files at the stored `cwd`), a bound one that has not run a turn is **rebound** (processes stop, `$RIG_DATA_DIR/sessions/<id>` goes, a host or persistent workdir stays), and after the first turn (a stored transcript update or a running turn) another agent is refused with invalid params: "This thread runs A. Start a new thread to use B." A composite value of the bound agent is forwarded to the harness with its own `session/set_config_option` or `session/set_model`, and re-applied whenever its ACP service restarts; the bare agent puts the harness back on the model it started with. The bound agent and `acp.innerModel` live on the session record, so `session/load` reports the current value. The harness's own `config_option_update` notifications refresh the known models and never reach the client.
- **Load, list, pin.** `session/load` resumes a stopped, failed, or archived session and replays its transcript, and an unbound one is answered as it is. A `recycled` session starts over under the **same id** (`SessionRegistry::renew_recycled`): same agent, inner model (`acp.innerModel`, re-applied when its ACP service starts), backend, workdir, guest workdir, name and create-time env, a fresh home, no replay of the create's initial work; the load answers at once (the create runs in the background, the paths follow as `_rig/session_fs`) and sends one agent message, "The previous session expired. This thread continues in a fresh session; earlier tool state is gone, the files are unchanged." Reusing the id instead of aliasing a new one keeps the editor thread, a session-scoped token and the name working, and the transcript stays one log at `/v1/transcripts/{id}`. `session/list` answers filtered by `cwd` and agent, without unbound sessions. `rig acp --session <name>` pins the proxy to one existing session: `session/new` resolves the name (or id) against the runtime, answers with that session's id, and the stored transcript streams, which is how the runtime hands work back to an editor. An unknown name fails `session/new` there. The runtime resolves a name wherever ACP takes a session id (`session/load`, `session/prompt`, `session/cancel`), so a session-scoped token — which cannot read sessions over HTTP — still drives its session by name. It also names the problem in the JSON-RPC `message`, not only in `data`, because T3 Code renders the message alone. The agent advertises `session/close`: closing stops the session's processes and keeps it loadable, which is what an editor's thread teardown calls; the reaper archives it an hour later. `session/cancel` stops the running turn **and** any prompt still queued behind it, so neither runs after the editor moved on.
- **Prompt content.** The runtime reads text blocks, so the proxy rewrites: a `resource_link` becomes its path, an `image` is uploaded to `$HOME/uploads/images/<uuid>.<ext>` and named by that path, anything else is dropped with a stderr line. A failed upload fails the prompt rather than dropping the attachment.
- **Local and remote are one path.** `--runtime` takes a URL or a runner name (`rig runner add`, or `RIG_RUNNER_<NAME>`); a local runtime is auto-started like every other command, whereas a remote one is the operator's. A certificate failure names `RIG_RUNTIME_INSECURE_TLS`. A remote runtime cannot see the editor's paths, so `session/new` gets `_meta.rig.workdir = { kind: "persistent", name: "t3-<project>-<hash>" }` unless `--workdir persistent:…|clone:…` or the editor chose one; the name is one safe segment, stable per absolute project path. A local runtime binds the editor's path in place and needs no override.
- **Remote file sync is Autobahn's job, driven through the exec channel.** Autobahn reaches a peer with `ssh` and has no pluggable transport, but it honours `AUTOBAHN_SSH`, the binary it invokes instead of `ssh`. `rig acp` writes a per-session shim and the hidden `rig acp-rsh` command speaks the little of `ssh` Autobahn uses (option prefix, `--`, host label, one command) and runs that command over `/exec/ws`. No SSH server exists on either side. The group is `rig-<label>` in the user's own `~/.autobahn/config.toml`, so `autobahn status` shows it; teardown removes the group, the shim, and the watcher. The relay learns the session's host workdir from the `_meta.rig` paths in the `session/load` answer, or from the `_rig/session_fs` notification that follows a `session/new` (that answer comes before the create, so it carries none), so a session-scoped token needs no read access, and a pinned session syncs only when its `guestWorkdir` is the editor's cwd. A missing `autobahn` binary is one stderr line and the session carries on.
- **Handing a session back.** The session page and the agent card (`GET /agents/<name>`) both render a "Connect an editor" block that mints a ticket **on click** (never at render time, so a cached page carries no credential) and shows the `rig://acp?runtime=…&agent=…&ticket=…` link; on a session it also shows the pinned `rig acp --session` command, and the block links to the agent card. `rig acp --link '<link>'` redeems it, saves the runtime in the book with the scoped token, and configures the editor: Zed's `agent_servers` entry is merged (a settings file with comments is refused rather than rewritten) and T3 gets the wizard rows, without `--agent` (one T3 provider per runner; the agent is picked in each thread's model picker). Linux registration is `assets/rig-connect.desktop`.
- **Out of scope, deliberately.** Editor `mcpServers` are ignored with a stderr line until rig's own MCP reaches a harness; editor permission prompts stay auto-answered until the runtime forwards them; ACP v2 is not spoken (the proxy advertises v1 and T3 negotiates down).

Specs: [`docs/superpowers/specs/2026-10-31-editor-acp-proxy-design.md`](./docs/superpowers/specs/2026-10-31-editor-acp-proxy-design.md), [`2026-12-19-acp-agents-as-models-design.md`](./docs/superpowers/specs/2026-12-19-acp-agents-as-models-design.md). ADRs: [`2026-10-31-editor-acp-proxy-adr.md`](./docs/adr/2026-10-31-editor-acp-proxy-adr.md), [`2026-12-19-agents-as-acp-models-adr.md`](./docs/adr/2026-12-19-agents-as-acp-models-adr.md).

## Rig boxes (`rig box setup`, `services.rig-box`)

A box is a Linux host where `rig-runtime` and `t3 serve` run side by side as one user, and T3's "Rig" provider launches this host's `rig acp` ([ADR](./docs/adr/2026-12-19-t3-code-box-adr.md), [spec](./docs/superpowers/specs/2026-12-19-rig-box-design.md)). NixOS uses the `services.rig-box` module; every other Linux runs `rig box setup [--yes] [--agents a,b] [--hostname h] [--connect-for email] [--t3-version v|latest]` (`rig-cli/src/cli/commands/rigbox.rs`, pieces in `rig-cli/src/rigbox/`). `rig box status [--json]` reports each step as `ok`, `todo`, `manual` or `blocked`. `rig box token [--url] [--admin-token-file] [--token-file] [--label] [--wait]` keeps or mints T3's token (below).

- **Seven steps, each checked first and skipped when done.** (1) bwrap found (`RIG_BWRAP`, `PATH`, nix-portable's) and able to run `--unshare-user`; on failure the three sysctls (`kernel.unprivileged_userns_clone`, `user.max_user_namespaces`, `kernel.apparmor_restrict_unprivileged_userns`) explain it and the fix is printed. (2) the administrative token and `~/.config/systemd/user/rig-runtime.service` running `rig runtime start --foreground`, enabled and started; a background runtime the CLI started earlier is stopped first; lingering is read with `loginctl` and `sudo loginctl enable-linger` printed when off. (3) `t3` from `PATH` or `~/.local/bin`, else the official installer with `T3CODE_VERSION` pinned (`T3_PINNED_VERSION`, the nightly `0.1.17-nightly.20261219.6451`); T3's scoped token checked or minted, then `RIG_RUNTIME_URL` and that `RIG_RUNTIME_TOKEN` in T3's `service.env`; then `t3 up --yes --no-connect --no-lan` when `t3 status --json` reports no service, or `t3 service restart` when an installed service has to read a changed `service.env`. (4) `sudo <t3> browser setup` printed. (5) `[acp] agents` written into the file the runtime's catalog reads, through `rig_core::acp_config` (the one reader and writer of that list; `rig_runtime_core::acp_catalog` re-exports its reader), other keys and comments kept. (6) `providerInstances.rig` upserted into `${T3CODE_HOME:-~/.t3}/userdata/settings.json`. (7) The routes: SSH host, a Caddy site for `--hostname` (port from T3's `server-runtime.json`, default 3773), `t3 connect --for`.
- **Ask, never escalate.** Every change is a question; `--yes` answers it, and without a terminal and without `--yes` nothing changes. Anything that needs root (sysctls, AppArmor profile, lingering, `t3 browser setup`) is printed, never run. Exit `1` only when a step is `blocked`.
- **Runtime access is the NixOS module's.** Plain HTTP on `127.0.0.1:7443` (`RIG_RUNTIME_PLAIN=1`, `RIG_RUNTIME_PORT`; `RIG_RUNTIME_PORT` in setup's shell picks another port), with the administrative token generated once into `~/.config/rig/box-admin-token` (64 hex characters, mode 0600; a box from before the split had it in `box-runtime-token`, and both installers move it over unchanged). The unit reads the file at start (`/bin/sh -c` with `$$`-escaped `cat`), so the token never appears in the unit, and `rig runtime start --foreground` writes `runtime.json` (`url`, `token`, `port`): the box owner's shell is administrator. T3's server gets `RIG_RUNTIME_URL=http://127.0.0.1:7443` and T3's scoped JWT as `RIG_RUNTIME_TOKEN` through `~/.t3/service.env` (mode 0600, other lines kept, as T3's `upsertServiceEnv` does), the counterpart of the module's `t3 serve` environment, so every `rig acp` T3 starts inherits them and `supervisor::background` takes the overridden URL without starting a runtime of its own. A JWT in `RIG_RUNTIME_TOKEN` never starts a runtime: when the overridden URL does not answer, `supervisor::prepare` refuses instead of running a runtime with T3's token as its administrative secret and rewriting `runtime.json`.
- **T3's token is scoped** (`rigbox::t3_token`, [spec](./docs/superpowers/specs/2026-12-19-rig-box-design.md#t3s-scoped-token)). `~/.config/rig/box-runtime-token` (mode 0600) holds a JWT with exactly `acp`, `session:create`, `upload` (ACP, the bind that creates a session, image attachments; `acp` also lets `rig shell` into the sessions it created), no `agents` claim (`[acp] agents` already filters the picker), no expiry, label `t3 on <host>`. `rig box token` (setup step 3, the module's `rig-box-t3-token` oneshot) presents it to `GET /v1/tokens` and keeps it when the runtime accepts it with those scopes; otherwise it mints a new one with the administrative token and `replaces: <old token>`, so the runtime moves the old token's sessions to the new `jti` (not retired) and T3's threads keep loading. A manual `rig token revoke` of T3's token is a revocation: its threads' sessions are archived; the next `rig box token` hands them to the new token and each thread's next turn resumes its session. On NixOS `rig-box-t3` `Requires=` the oneshot, which is `PartOf=` the runtime: restarting the oneshot or the runtime restarts T3 with the current token. A T3 terminal inherits the JWT: `rig shell .` works there, administrative commands do not. Sessions T3 created with the administrative token before the split are not adopted. A shell without `RIG_RUNTIME_URL` also lands on the box runtime: `supervisor::background` keeps a runtime that `runtime.json` names on a plain loopback URL when it answers with this CLI's version, instead of preparing a TLS one over its record (setup prints the `export RIG_RUNTIME_URL=…` line anyway). The unit carries `PATH` and the `RIG_*` directory variables of the shell that ran setup, and a `# rig runtime <version>` line: a rig of another version sees a changed unit and restarts the service. After `rig update`, rerun `rig box setup`.
- **Seeding is guarded** (`rigbox::t3_settings`). Only when `t3 --version` is in `[TESTED_MIN, TESTED_MAX)` (0.1.10 to before 0.2.0; a `-nightly.<yyyymmdd>.<n>` or `-preview.…` build counts as its release line, T3's `cliRelease.ts` format, any other suffix is refused) and the file parses as a JSON object whose `providerInstances.rig`, if present, is an `acpRegistry` instance with string `source`/`commandPath` and a string-array `commandArgs`. Rig sets `source = "local"`, `commandPath` = this binary's canonical path, `commandArgs = ["acp"]`, and `displayName = "Rig"` only when missing; other instance fields and other instances stay. An unchanged file is not rewritten. Anything else prints the `t3_fields` wizard rows instead. Key order may change on a rewrite (serde_json without `preserve_order`).
- **NixOS: `nixosModules.rig-box`** (`nix/rig-box/module.nix`), the same box as system units with `User=`: `rig-box-runtime` runs `rig runtime start --foreground` (so `runtime.json` is written the way setup's runtime writes it, `RIG_RUNTIME_BIN` names the packaged runtime), `rig-box-t3` runs `t3 serve` with `RIG_RUNTIME_URL`/`RIG_RUNTIME_TOKEN` and seeds T3 in `ExecStartPre`, `rig-box-t3-connect` runs `t3 connect --for` once. Same port, token file, mode and token format as setup; the token is generated on first start. Options: `enable`, `user`, `agents` (written to `[acp] agents`, rest of the file kept), `package` / `runtime.package` / `t3.package` (this flake's `packages.<system>.{rig,rig-runtime,t3code}`), `runtime.{port,workspace,environment}`, `runtime.ssh.listen` (opt-in `RIG_SSH_LISTEN`, off by default), `t3.{port,baseDir,seedProvider,hostname,connectFor,browser}`. It enables nix-ld (the desktop SSH launcher's downloaded T3, T3's preview Chromium), flakes, user namespaces for bwrap, and Caddy with ACME when `t3.hostname` is set. Keep `t3.baseDir` at `~/.t3`: the desktop SSH launcher adopts the server named in `~/.t3/userdata/server-runtime.json`.
- **Packages.** `rig` and `rig-runtime` build from this checkout with nixpkgs' rustc (`nix/rig.nix`, source limited to `VERSION`, `rig-cli/`, `runtime-rs/`; the `slopkit-analytics` git dependency's hash is pinned there and changes when `Cargo.lock` moves it; `aws-lc`, `zstd`, `sqlite` are system libraries because nixpkgs' rustPlatform links -sys crates against them). `t3code` is the upstream release archive pinned to the same nightly as `T3_PINNED_VERSION`, autoPatchelf'd (`nix/t3code.nix`); nixpkgs' `t3code` (0.1.8) is below the tested floor. The module's seeding (`nix/rig-box/seed-t3.py`) applies the same version range, suffix rule, field check and upsert as `rigbox::t3_settings`, with `commandPath = /run/current-system/sw/bin/rig`. Bump T3 in both installers together.
- **End-to-end VM test:** `nix build --no-link .#checks.x86_64-linux.rig-box` (KVM, builds rig from source, offline: the runtime builds `echo` from a cut-down workspace checkout, `runtime.workspace`, whose outputs and nixpkgs are already in the VM's store). It checks the units, seeding and its idempotence, the token convention and `runtime.json` (T3's environment holds the JWT, never the administrative token), `rig` in a shell with and without `RIG_RUNTIME_URL`, the `model` option of `rig acp` listing `[acp] agents` (echo, claude-code, codex; the last two are only listed, no credentials), a real T3 thread turn bound to its worktree (one echo session, owned by T3's token), `rig shell .` from the worktree with the owner's token and with T3's, revoking T3's token and restarting `rig-box-t3-token` (a replacement owns the thread's session; the thread's next turn runs there), and a JWT minted on the box (`acp`, `session:create`, `--agent echo`, a bag secret) used by a second `rig acp --runtime` client: codex refused, echo bound, the bag in the harness environment of that session only (`nix/rig-box/acp-client.py`, `nix/rig-box/proc-env.py`). A `rig shell` does not carry the bag; only the harness and the session's processes do.
- **Tests.** `rig-cli/tests/cli_box.rs` runs setup with `PATH` holding only stub `systemctl`, `loginctl`, `bwrap` and `t3`, so a missed stub fails rather than reaching the host, and an in-process stub of `/healthz` and `/v1/tokens` on `RIG_RUNTIME_PORT` that mints, lists and revokes T3's token. `scripts/test-box-setup.sh [--binary dist/rig-linux-x64] [--apt]` repeats it as a non-root user in `debian:stable-slim` under podman or docker (`--apt` installs the real bubblewrap). It is not a CI job: every job runs on the `nix`-tagged shell runners and none uses a container engine today, so run it by hand before changing the box steps.

## Layers (capability model)

Layers are the unit of composition. Agents use ordered compose lists. Later layers override earlier ones unless a path is **mergeable**. Every agent composition starts with **base** (`repo.slopkit.dev/base:latest`); agents do not list it.

### Skills (native entity)

Skills are first-class composed data, not a harness-specific file drop.

- Layers **declare** them (`agent.layers.<name>.skills` — local `path` or GitHub `repo`+`rev`+SRI `hash`).
- `lib.eval` **collects** them onto the agent (`agent.skills`; later compose entries win on the same name).
- Materialize always installs the canonical tree at `skills/<name>/`.
- The `layers/opencode` layer installs that tree into `.config/opencode/skills`, `.agents/skills`, and `opencode.json` `"skills": ["~/skills"]`; Claude Code’s harness module installs it into `.claude/skills`. Defining a skill is enough — do not add per-harness copies or `files."opencode.json"`.

GitHub skills are pinned with **`rev` + SRI `hash`** (`sha256-…`), resolved by Nix via `pkgs.fetchFromGitHub` in [`modules/agent/skill-src.nix`](./modules/agent/skill-src.nix) during `materialize.nix`. Optional `skill` selects a subdirectory (`skills/<name>` or `<name>`). Example:

```nix
skills = [{
  name = "find-skills";
  repo = "vercel-labs/skills";
  skill = "find-skills";
  rev = "435076e78988e1e6ec40d00b0b1d76bdbbc5419a";
  hash = "sha256-qD+gGPYjgbArf1Nz5rtlJVCS/2KNTuspag/B079l014=";
}];
```

If the repo contents at that rev change, the hash no longer matches and the Nix build fails. Kit does **not** run `npx skills add` or pass skill paths into Nix.

Local and GitHub skills compose the same way in the ordered layer list.

### Models (portable)

Layers declare `models.default` and `models.providers.<id>` (`kind`, `baseURL`, `apiKeyEnv`, model display names). Harness modules map that into vendor config. The DeepSeek layer is a model provider, not an OpenCode JSON file.

### Harness modules and OpenCode

Each harness is a Nix module in [`modules/harness/`](./modules/harness/) that receives the composed agent (`skills`, `hooks`, `models`) and returns generated `files` plus `skillLinks` to canonical `skills/`.

| Harness/module | Skill install | Generated from |
|---|---|---|
| **claude, flue** | `.claude/skills` / service files | Claude hooks → `.claude/settings.json`; Flue → session service + `harness.json` (portable hooks) |
| **`layers/opencode`** | `.config/opencode/skills`, `.agents/skills` | models → native 2.x `opencode.json` (`providers`, `permissions`); hooks → `.opencode/plugins/kit-hooks.js`; collected tools → `.opencode/tools/` + `.opencode/plugins/kit-tools.ts`; service → `services.opencode` (ACP on stdio, no `ready`), `tty` → TUI on a fork |
| **`layers/claude-code`** | (the claude module's `.claude/skills`) | no vendor files; `claude` + `claude-agent-acp` packages, `services.claude` (ACP on stdio, no `ready`), `tty` → `claude` |
| **`layers/codex`** | none yet | `codex` + `codex-acp` packages, `services.codex` (ACP on stdio, no `ready`), `tty` → `codex`; `acp.sh` writes `~/.codex/auth.json` from `CODEX_AUTH` or `OPENAI_API_KEY` |

Materialize applies the Claude and Flue harness modules, plus the stacked OpenCode layer when present. OpenCode is not a harness module. `packages.opencode` is an alias of `default`. `rig build --harness opencode|claude` still checks that harness’s files exist; it does not build a different derivation.

Cursor, Windsurf, Pi, Codex — add a module when needed (`docs/superpowers/roadmap.md`).

**OpenCode 2.x (`layers/opencode`).** `pkgs.opencode` from the flake's nixpkgs. `services.opencode` runs `harness/opencode/acp.sh`: `cd` to the workdir, then `opencode acp`, ACP on stdio with no `ready` probe (2.x dropped `--cwd/--hostname/--port`; `session/new` carries the cwd). `opencode acp` starts a private `opencode serve --stdio` (random port and password) and exits when stdin closes; it advertises `loadSession`. Nothing runs at build time, so there is no init home and no npm install: the generated plugins import nothing from npm and the openai-compatible provider is built in (`@opencode/ai/providers/openai-compatible`). `opencode.json` is native 2.x config: `providers.<id>` with `package`, `env: [apiKeyEnv]`, `settings.baseURL`; `disableNativeTools` → `permissions` = deny `*`, then allow each layer tool. Plugins are 2.x modules (`export default { id, setup(ctx) }`) that OpenCode finds in `$HOME/.opencode/plugins/` (configured plugin paths must be directories, so the layer relies on discovery): `kit-hooks.js` registers the portable hooks and `kit-tools.ts` adds each layer tool with `ctx.tool.transform`. A layer tool source (`tools.<name>.source`) default-exports `{ description, input, execute }`: `input` is JSON Schema and `execute(input, context)` returns a string or `{ content }`; the V1 `tool()` helper from `@opencode-ai/plugin` is gone. `.config/opencode/service.json` is `{"disabled": true}`, so no `opencode` command in a session (the TUI, `opencode run` in `rig shell`) starts OpenCode's background service: its startup sweep resumes every turn whose claim is still held, including the turns the ACP service is running. Separate private servers sharing the store do not sweep.

**Codex (`layers/codex`).** `pkgs.codex-acp` (the ACP project's TypeScript adapter, which runs `codex app-server`) and `pkgs.codex` from the flake's nixpkgs; nixpkgs points the adapter's `CODEX_PATH` at that `codex`, so the service and the TUI run one binary. `services.codex` runs `codex-acp` on stdio with no `ready` probe; it advertises `loadSession`, and conversations live in `~/.codex/sessions`, so `~/.codex` is on `lifecycle.keepPaths`. The app-server reads credentials only from `~/.codex/auth.json`: `OPENAI_API_KEY` in env counts only when a client calls ACP `authenticate`, which the runtime does not, and `session/new` then fails with `auth_required`. `harness/codex/acp.sh` therefore writes `CODEX_AUTH` verbatim, or `{"OPENAI_API_KEY": …}`, to that file with mode 0600 before exec. Codex replaces the file (temp file and rename in `~/.codex`) when it refreshes ChatGPT tokens and the old refresh token dies, so the wrapper keeps a hash of the env value it last wrote (`~/.codex/.rig-auth-source`) and rewrites only when the file is missing or the env value changed. `service:codex` is on the secret-guard privileged list, because a fake written into a file is never swapped back. Skills and `AGENTS.md` for Codex wait for a `modules/harness/codex.nix`.

### Sandbox (default deny)

Each layer may declare **sandbox** policy. **Default for an agent runtime: nothing is allowed** until layers (or the agent) grant it.

| Policy | Default | Layer grants |
|---|---|---|
| **Egress network** | Deny all | Allow by **domain**, **IP**, or **subnet** (CIDR) |
| **Filesystem writes** | Deny all (except runtime-managed ephemeral paths the runtime defines) | Allow writes only under listed **paths** (globs or prefixes) |

Merge across the composition: **union of allow rules** from composed layers — **later layers may widen** (add allows). An agent may set additional allows. Explicit **deny** lists (if present) apply after allows; later compose entries win on conflicting deny/allow for the same selector. Build fails on malformed selectors.

Enforcement is backend-specific (Firecracker net + guest LSM/landlock / runtime proxy; `nix` backend uses the best available host controls and must document gaps). No grant ⇒ no access.

Example (`gitlab` layer):

```nix
sandbox = {
  network.allow = [
    { domain = "gitlab.com"; }
    { domain = "*.gitlab.com"; }
    { cidr = "…"; }  # optional self-hosted
  ];
  fs.writeAllow = [
    "/workspace"
    "/tmp/rig-*"
  ];
};
```

### Files

- **Default:** same destination path from two layers → **build error**, unless byte-identical (then OK, once).
- **Mergeable paths** (configurable; defaults include `AGENTS.md`): concatenate in **compose order** (base → later), with clear separators / provenance headers.
- Non-mergeable conflicts with differing content always fail the build.

### Hooks module (cross-harness)

Layers declare **portable** hooks (`session.start|idle|end`, `prompt.submit`, `tool.before|after`, `permission.ask`, …).
Each harness module or vendor layer maps them into vendor files (Claude `settings.json`, OpenCode plugin, …). Unknown hook ids for a given surface are skipped.

A hook is a shell command. It receives the pending event as JSON and blocks the tool by exiting non-zero:

| Surface | Event | Payload | Blocking |
|---|---|---|---|
| Claude Code | `PreToolUse` (`*` matcher) | event JSON on stdin (`.tool_name`, `.tool_input`) | exit `2` blocks the call and returns stderr to the model |
| OpenCode plugin | `ctx.tool.hook("execute.before")` / `("execute.after")` | `$KIT_HOOK_META` = `{ hook, layer, input, output }`; `input` = `{ tool, sessionID, callID }`, tool input at `.output.args` (shell command at `.output.args.command`); `tool.after` adds `.output.status` and `.output.result` or `.output.error` | `tool.before`: any non-zero exit blocks; the plugin throws the hook's captured stderr |
| Flue service | `agent_start` → `session.start`, `submission_queued` → `prompt.submit`, `idle` → `session.idle`, terminal `tool` → `tool.after` | `$KIT_HOOK_META` = `{ hook, layer, event }` (session events), `{ hook, layer, input }` (`prompt.submit`), or `{ hook, layer, input, output }` (`tool.after`, shell exit code at `.output.exitCode`) | non-blocking; `tool.before` is **unsupported** for Flue (no harness-level pre-tool hook) |

On OpenCode, `prompt.submit` (`ctx.session.hook("prompt")`) and `permission.ask` carry `{ hook, layer, input }` with no `output`; `permission.ask` runs only when a rule evaluates to `ask`, and a non-zero exit turns it into a deny. Session events carry the 2.x `event`: `session.start` on `session.created`, `session.idle` when a turn ends (`session.execution.succeeded|failed|interrupted`), `session.end` on `session.deleted`. OpenCode hooks get stdin from `/dev/null`. The Flue service subscribes to the `@flue/runtime` observation stream before `start()` (`layers/flue/server/src/portable-hooks.mjs`) and reads its `hooks` from `$HOME/harness.json`. Because Flue's shell tool does not flag a non-zero exit as a tool error, `tool.after` reads success from the exit code, not `isError`; `tool.before` cannot block and is skipped, not faked. The JS surfaces share `KIT_HOOK_META`'s 64 KiB bound and drop order through [`modules/harness/hook-meta.mjs`](./modules/harness/hook-meta.mjs); the Claude surface uses stdin JSON instead. Read stdin only when `KIT_HOOK_META` is unset (`layers/worktrunk/files/worktrunk-git-guard.sh`). `KIT_HOOK_META` is capped at 64 KiB because a single exec env string cannot exceed `MAX_ARG_STRLEN` and a tool argument can: past the cap the encoder drops `output` (`outputOmitted: true`), then everything but `hook` and `layer` (`metaOmitted: true`). Treat a missing field as "no detail available" and fail open, never block on it.

### Capabilities

`depends`, `skills`, `models`, `packages` (Nix pkgs → session root and materialize `.agent/packages` + `runtime.json` `path` for `rig attach`), `mcp`, `services` (collected like `mcp`; materialize writes `services.json`; service `work.kind` is `http` or `acp`, and an HTTP service sets `work.replay = true` to accept a replay of an interrupted turn), `secrets` (secretspec), `env`, `contextEnv` (env name → dotted `context.json` path; materialize writes it to `runtime.json`; the runtime applies it to the harness and service env — see [Sessions](#sessions)), `tty` (the harness terminal `rig attach` runs — see [Harness surfaces](#harness-surfaces-tty-and-web)), `files`, `sandbox`, `scripts`, `hooks`, `triggers`, `triggerProvider`, `tools` (harness tools; OpenCode installs `.opencode/tools/<name>.ts` and registers it from `.opencode/plugins/kit-tools.ts` — the attr key is the tool name, e.g. `slack-send-message`; the source default-exports `{ description, input, execute }`; not MCP), `disableNativeTools` (deny built-in harness tools; keep collected layer tools), plus a `module` escape hatch (not auto-imported). First-class `packages` / `scripts` are unioned in `modules/agent/default.nix`. Optional sibling `layers/*/devenv.nix` files may set devenv options (`languages.*`, etc.) behind `config = lib.mkIf config.agent.layers.<name>.enable { … }` for anyone who imports those modules into a devenv — the **root** project devenv does not. Never `imports = config.…`. The `shell` layer contributes `bashInteractive` on `packages`. Agents that need Python list it themselves.

### Remote layers (v1 — core)

Fetching layers from a **named registry** is required from day one (not deferred). Registry entries are **flake refs + locks** (`flake-ref.json` with `url` and `narHash` / rev). `rig pull` caches the ref; it does not feed directory copies into materialize. Local paths and remote flakes compose identically as flake inputs. Hub UI may come later; **registry client + flake lock cache** are in v1.

## Secrets

- SecretSpec per layer (`extends` + scopes); inject at process start; do not bake tokens into rootfs/snapshots without encryption + policy.
- **A layer names its secrets; the runtime names none.** On session start and on each turn, the runtime reads the materialized manifest chain (`<root>/secretspec.toml` and the `secrets/<layer>.secretspec.toml` files it extends) and resolves every name declared there, required or optional, through the `env` and dotenv providers. That resolved set becomes the harness env, the session services env, and the `GITLAB_TOKEN` used by a `clone` workdir. A host variable no composed layer declares never reaches the session, and a layer's secretspec `default` supplies a value the host lacks. Optional secrets the host does not provide are skipped; `rig session create` and `rig run` still refuse to start a workspace agent when a required one is missing.
- The runtime carries no allowlist of agent secret names and no `KIT_TOKEN_<ROLE>` fallback. Per-role tokens arrive as create-time session `env` (trigger ingress seeds them from `x-kit-session-env`) or in the creating JWT's secret bag (a trigger request carrying a JWT as `Authorization: Bearer` creates its session as that JWT, bag included; the provider secret still admits the request).
- **One precedence, every surface** (`rig_runtime_core::session_secrets`): layer secrets < the creating token's bag < create-time `env`, then context env and fixed values. A session created with a JWT keeps its bag sealed to the runner key (`bagSealed`, apart from `envSealed`, so an export never carries it) and resumes without its caller; a request that carries that JWT on a route naming the session (or on `/v1/acp`, at most every 30 s) re-resolves the bag and reseals the copy, logging removed names. Bag values never appear in responses, logs or overlays.
- **File secrets.** `secrets.CODEX_AUTH = { file = ".codex/auth.json"; mode = "0600"; }` keeps the secret in the manifest and adds it to `secretFiles.json`; the runtime writes the winning value to `$HOME/<file>` with that mode at every start and resume and does not export it as env. Paths that leave the home or cross a symlink are refused. A tool may refresh the file; the refresh is not written back and the next start overwrites it.

## Doc index

| Doc | Purpose |
|---|---|
| [`docs/adr/`](./docs/adr/) | **Accepted ADRs** (see [`README`](./docs/adr/README.md)) |
| [`docs/adr/2026-08-30-flake-architecture-adr.md`](./docs/adr/2026-08-30-flake-architecture-adr.md) | Flake-native layers & agents |
| [`docs/adr/2026-09-01-root-devenv-dx-only-adr.md`](./docs/adr/2026-09-01-root-devenv-dx-only-adr.md) | Root devenv = monorepo DX only |
| [`docs/adr/2026-10-31-editor-acp-proxy-adr.md`](./docs/adr/2026-10-31-editor-acp-proxy-adr.md) | Editors drive rig agents over ACP through a stdio proxy |
| [`docs/adr/2026-11-29-universal-address-oci-images-adr.md`](./docs/adr/2026-11-29-universal-address-oci-images-adr.md) | Universal addresses, OCI images, encrypted session overlays, runners |
| [`docs/superpowers/specs/2026-11-29-run-export-overlays-design.md`](./docs/superpowers/specs/2026-11-29-run-export-overlays-design.md) | UX audit; `rig run`, OCI export, session overlays, remote runners, dev-env activation (planned) |
| [`docs/superpowers/specs/2026-09-01-native-skills-harness-modules-design.md`](./docs/superpowers/specs/2026-09-01-native-skills-harness-modules-design.md) | Native skills + harness modules |
| [`docs/superpowers/specs/2026-09-12-layer-triggers-design.md`](./docs/superpowers/specs/2026-09-12-layer-triggers-design.md) | Layer webhook triggers + trigger providers |
| [`docs/superpowers/specs/2026-09-13-trigger-session-identity-design.md`](./docs/superpowers/specs/2026-09-13-trigger-session-identity-design.md) | Trigger `session` Mustache; Slack workspace+channel upsert |
| [`docs/superpowers/specs/2026-09-13-opencode-acp-session-service-design.md`](./docs/superpowers/specs/2026-09-13-opencode-acp-session-service-design.md) | OpenCode ACP session service |
| [`docs/superpowers/specs/2026-10-27-runtime-web-ui-ux-fixes-design.md`](./docs/superpowers/specs/2026-10-27-runtime-web-ui-ux-fixes-design.md) | Runtime web UI fixes (session list, start form, chat) |
| [`docs/superpowers/specs/2026-10-31-editor-acp-proxy-design.md`](./docs/superpowers/specs/2026-10-31-editor-acp-proxy-design.md) | Editor ACP proxy (`rig acp`), guest path identity, uploads, remote sync |
| [`docs/superpowers/specs/2026-11-15-runtime-restart-without-losing-work-design.md`](./docs/superpowers/specs/2026-11-15-runtime-restart-without-losing-work-design.md) | Restarts that drain turns, resume ACP conversations, and deploy only real image changes |
| [`docs/superpowers/specs/2026-11-20-rust-compilation-cache-design.md`](./docs/superpowers/specs/2026-11-20-rust-compilation-cache-design.md) | `mbx` compilation cache on the `mbx-cache` server |
| `docs/superpowers/roadmap.md` | Deferred / unlocked features |
| `docs/superpowers/research/` | Protocol, suspend, MicroVM notes |

## Learned User Preferences

- Pin the slopkit/push deploy catalog component to `@main`, not `@latest`.
- Keep the `nixos/nix` runtime image and install Bun 1.4 with the official installer; do not switch to Debian or use `nixpkgs.bun`; in CI use `bun` / `bun run`, not `bunx` (the official installer may omit `bunx`). Compile and ship portable `rig` binaries for glibc Linux and macOS (FHS loaders, not a `/nix/store` interpreter, not musl/Alpine); bake `rig version` with `--define process.env.RIG_*` as those exact identifiers (do not alias `process.env`); `install.sh` and CI must select/publish `rig-linux-x64`, `rig-linux-arm64`, `rig-darwin-arm64`, and `rig-darwin-x64`. `install.sh` must not install packages or modify the host (no ld-linux symlink); embed or use what is already on the system — on NixOS wrap the FHS binary and take `bwrap` from nix-portable. Bash scripts, including published `install.sh`, use `#!/usr/bin/env bash`. Cross-distro smoke of the Linux binaries uses QEMU only (`scripts/test-rig-vms.sh`; not Incus; no macOS in that harness; Ubuntu latest only, not a second LTS guest); cache disk images and destroy VM runtime data after the run. Cross-build ARM and Darwin images from Linux and push them; do not run x86 closures on ARM via qemu-user/binfmt; do not treat cards without a `system` field as x86_64-linux.
- Treat download time, launch time, and response time as first-class. Do not add serial work or extra round trips on pull, session create, or first token.
- Do not add Authelia/SSO to the runtime hosted website; keep `GET /` public. `rig session create` prints a human-readable summary (not raw JSON) and `<origin>/sessions/<name>?login=<ticket>`. Mint the ticket with Bearer `POST /v1/login-tickets` (one-time, 15 min; not the API token). Opening the link redeems it into the `rig-runtime-token` cookie and 303s with `login` stripped; replay/unknown/expired is 401. Old runtimes without the endpoint omit `login`. The start-session Agent field is a SlopKit combobox of pulled images (avatar, name, `:tag`; list `latest` only; allow pasting any ref).
- Session list has a Logs button to `/sessions/:name` with Session (ACP) and Process (stdout/stderr) tabs streamed over `/v1/sessions/:id/logs/ws` (cookie or bearer); Session tab is a same-origin iframe (`/transcript`) using native AI Elements Conversation / Message / Tool / Reasoning / Shiki CodeBlock (do not skip Shiki); process and ACP frames persist in the SQLite session log store and are read back into an in-memory per-session ring the first time a client attaches to that session — no session replays at startup — and the ring caps the replayed window at 1.5 MB and drops the oldest frames. The logs WebSocket must send application ping/pong so Cloudflare does not idle-drop it (~100s with no messages). The transcript iframe must not open that socket until the parent token is valid; a handshake that never opens (401, missing cookie) must stop instead of reconnecting (retries remount the conversation). Do not show “No messages yet” while connecting, on stream error, or while status is `creating` — creating should say the session is still starting and link to process logs with `href="/sessions/<name>#process" target="_parent"` (empty `href=""` navigates the parent to `/transcript`). Bind iframe timers to `Window` so Firefox does not drop the backlog.
- The runtime web UI keeps state on the page instead of reloading it. `/` polls the session list every 5 s and replaces only `#session-list` and `#stats-row`, so a half-written prompt, an open settings modal, focus and scroll survive (the detail page keeps its 5 s status poll). Start sits in a `.start-head` row beside the form heading, never under the agent combobox popover; the combobox keeps the last typed value in `typedAgent` and submit falls back to it, accepting a known option, `name:tag`, or a value with `/` or `:`, and rejecting a bare filter word. Stopping asks `window.confirm` on both pages. Every page derives the session avatar from the agent name (`/avatars/<name>.svg` for image refs); a session record carries `avatarUrl` only when the creator supplied one. A stale catalog avatar falls back once to that generated mark, and a capture-phase error listener covers rows the 5 s poll replaces. Failed sessions stay listed with their reason, `failed` and `archived` chips are not green, form errors render as pages with a way back, and a dead session's composer is `readonly`. The session header centers the avatar and name, keeps the Session/Process tabs and Stop on the right, and carries the raw id, uptime and image reference in Context → Session; Stop is offered for `failed` sessions too. The session filesystem is browsable over HTTP: `GET /v1/sessions/:id/files` lists the workdir tree, `?root=1` lists the virtual agent root, and `GET /v1/sessions/:id/file?path=…` returns a text preview. The virtual root is one tree: the materialized home at `home/agent` plus the workdir merged at `home/agent/workdir`. The listing answers `{ files, truncated }`, sorted and de-duplicated, and stops at `MAX_SESSION_PATHS` (20 000) with `truncated` set when it fills. A preview answers `{ path, content, binary, truncated, size }`: it reads at most 512 KiB (`MAX_PREVIEW_BYTES`) and sets `truncated` when the file is longer; a NUL byte marks it `binary` and empties `content`. Both reject `..`, paths outside the two roots, symlink escapes, `.git`, `.ssh`, `.gnupg`, `.aws`, `.netrc`, `.git-credentials`, `copies.json` and `.sock` files. Nothing loads this list with the session page; a large repo must not bloat every session load. The Files tab that calls the endpoints lives in the `slopkit/ui` chat element, and the runtime page renders only the Session and Process tabs. Agent data embedded in inline scripts is escaped. Design: [`docs/superpowers/specs/2026-10-27-runtime-web-ui-ux-fixes-design.md`](./docs/superpowers/specs/2026-10-27-runtime-web-ui-ux-fixes-design.md).
- On publish, reuse `$XDG_CACHE_HOME/rig/nix-cache` and skip `nix copy` when the closure is already there; skip cache upload and card rewrite when the remote `card.json` **for the tag being published** already carries this `storePath` (package-less: skip when that card already exists). The cache sync covers only the closure of the paths that publish copied, never the whole local cache — that dir keeps every image ever built on the machine, and walking it re-PUT thousands of unrelated narinfos per publish. A narinfo or `nix-cache-info` is PUT only when the remote object is missing or its size differs, so an unchanged republish uploads nothing while a stale narinfo is still replaced. One `rig publish` run memoizes the keys it ensured, so a layer published before the agents that compose it is not probed again. Publish writes exactly the requested tags — no implicit `:latest`, no auto-added SHA tags. Do not rewrite third-party entries off the repo home page.
- Keep the harness runner harness-agnostic (no Flue-specific knowledge); `@flue` and Flue Node layout belong in the flue layer. Prefer Flue as a warm session service, agent Node packages under `/lib` with Flue-only resolve, workspace deps under workdir/`node_modules`, and no HOME→`/lib` mapping. Prefer layers to declare language/runtime deps via generic language modules so agent and workspace installs do not conflict. Layer `tools` are harness tools (not MCP); OpenCode installs `.opencode/tools/<name>.ts` (attr key is the tool name, e.g. `slack-send-message`); `disableNativeTools` denies built-in harness tools and keeps collected layer tools. The `opencode` layer Nix-builds `@opencode-ai/plugin` and materialize records it in `copies.json` (plus a store symlink) with `package.json` and the lock under both `.config/opencode` and `.opencode`. Materialize of an agent with `ready.tcp` services creates a throwaway `$HOME`, runs those services until they listen, then snapshots generator `initCapture` dests into a store path and points `copies.json` at them. Session create reflink-copies those dests into `$HOME` (`cp --reflink=auto`) so a new home does not bun-install. Bump `layers/opencode/plugin/package.json` and its lock for a newer plugin, independently of `pkgs.opencode`. Generators may return `copies` and `initCapture` for any store tree that must be writable in `$HOME`.
- Prefer a dedicated `secret-guard` layer over general secrets options: the engine submodule stays `description`/`required`/`default`; the layer extends `secrets.*.secret`. Keep the privileged-process list on that layer (`harness:`/`service:`/`mcp:`); other layers and agents may change it.
- Agents and layers can both declare triggers (many per agent or layer). Vendor layers (e.g. `slack-triggers`, GitLab, GitHub) own auth and the trigger kinds they expose; webhook endpoint shape is up to the vendor layer. Optional Mustache `session` names the upserted session (Slack: `{{payload.team_id}}-{{payload.event.channel}}`). Document triggers on the rig website, not in this monorepo.
- Layer names and ids (and their `layers/<name>` directory) are dash-names (kebab-case). Nix option keys, generated artifacts, and JS/TS identifiers are camelCase. Repo file names and skill ids stay kebab-case (the Agent Skills `name:` must be lowercase and match `skills/<name>/`). User-facing names are `rig`; Nix uses `layer`, `agent`, `rig.layers`, `rig.catalog`, `rig.lib.workspace`, and `rig.lib.eval`.
- When asked to implement something, ask which of: Keep in Cursor (this session implements, Agency skill still tracks kit work), Dispatch to Rig (open kit::spec or kit::task and hand off to remote Agency agents on production Rig), or Execute without the Agency skill (no .slopkit/ files, no kit MRs). Do not default.
- Product analytics uses a separate SlopKit deployment at `analytics.slopkit.dev`, with a versioned event catalog and panel in the `rig-analytics` repository. Keep telemetry enabled by default, expose `rig config analytics on|off`, and report through the published `@slopkit/analytics` npm package (`events.track` + `metrics.record` / `recordMany`, then `flush`) with an anonymous install ID — do not vendor it or depend on a sibling `file:` path. Both CLI and runtime emit on the same pipeline (runtime owns session create/start/complete/suspend/resume, turns, and triggers; CLI does not double-count session create/start). The SDK POSTs `/v1/batch` and `/v1/metrics`; it does not open DuckDB. Rig owns sanitization and may send only aggregate counts/timings — no paths, argv, tokens, payloads, or session names. Panel pages for turns, triggers, and publish/build live in `rig-analytics`.

## Learned Workspace Facts

- Remote relay hostname is `https://rig-runtime.slopkit.dev` (not nested `relay.rig.slopkit.dev`; `*.slopkit.dev` does not cover two extra labels).
- `rig attach` maps stdio to the agent process (harness), not a shell; `rig shell` is the interactive session shell. Both start on the runtime and attach from the local machine (`--runtime` / `RIG_RUNTIME_URL`); do not bwrap into relay `/data` paths on the laptop. Bubblewrap `--chdir`s to `/home/agent/workdir`; rewrite `./` command paths onto `/home/agent` so session services (OpenCode `./harness/opencode/acp.sh`) find files in agent home.
- GitLab project is `gitlab.techtailors.net/slopkit/rig`; keep it as the only git remote and do not re-add Cursor `origin`. This repo replaces the previous relay. Agency child webhook is `https://relay.slopkit.dev/hooks/gitlab`. Overlays live under `.slopkit/` (`config.ts`, specs, plans). `kit:ensure-agent-members` is the manual default-branch job from the Agency template. Register the project webhook (push, issue, MR, note) with that URL; do not only document it. The product website lives in GitLab `slopkit/rig-website` (static slopkit UI, family header/footer, `https://rig.slopkit.dev`); do not add `website/` or a resources page in this monorepo. Public `install.sh` is served from that site and must pick the host artifact (`rig-linux-x64|arm64`, `rig-darwin-arm64|x64`); CI publishes those plus `install.sh` to the generic `rig` package. The live stub and fetched installer both use `#!/usr/bin/env bash`. `rig update` downloads that installer and execs bash on it. When nix is missing, `install.sh` installs nix-portable to `~/.local/bin/nix` (do not upload nix-portable from CI).
- Runtime deploy must stay `privileged = true` so bwrap user namespaces work on the relay; do not bind-mount the runtime container's host bash store path over the dest-store session root — the published root already provides `/bin/bash`. Session-root tools (find, htop, grep, sed, vi, nano, which, clear) and CA certs belong in the published base layer, not runtime workarounds. Session create skips `nix copy` when the agent store path already exists on the runtime PVC; first create after a republish (new hash) still pulls. Agency preview PVC is 5Gi (not prod's 20Gi). Prod and preview `deploy.nix` pass `SLACK_SIGNING_SECRET` and `SLACK_BOT_TOKEN` from GitLab CI variables the same way as `DEEPSEEK_API_KEY`.
- Package-less layers (e.g. unslop) are not bwrap roots and must not include shell; they still merge into agent roots that are.
- Pulled agents and local runtime do not require a workspace flake; that is only for authoring custom images. `rig workspace new` creates the empty `rig.lib.workspace` flake, and `rig layer new` / `rig agent new` can initialize one in place. `rig workspace update [--input NAME [--ref REF]] [--no-agents]` refreshes the root flake plus every `agents/*` flake (`nix flake update`, or `flake lock --update-input NAME`), so a consumer repo does not hand-roll Nix locks in CI. Default session name from an agent image ref is the artifact name (`deepwriter`), not the tag (`latest`). A runtime tree with `flake.nix` but no `.git` (the container image) treats a bare agent name as `name:latest` and pulls it — do not nix-eval `/app`. A git checkout still builds from the catalog. Agent webhook routes 404 until that image is on the runtime.
- Runtime image builds must `COPY patches/` before `bun install --frozen-lockfile` because `bun.lock` references patched deps (e.g. `secretspec@0.20.0.patch`).
- `repo.slopkit.dev` is the default named registry (Garage website bucket); `loadCatalog` must prefer anonymous HTTPS `catalog.json` before S3 so publish does not wipe foreign home-page entries. Its bucket, ingress and CORS headers are the Push static app `deploy/repo/deploy.nix` (jobs `deploy:repo`/`wait:repo`, `staticUpload = false`: Push uploads nothing; `rig publish` uses the Push-created key from Secret `slopkit-rig-repo/slopkit-rig-repo-s3`, copied into the masked `AWS_*` CI variables); change CORS there, not on the bucket.
- Opt-in `secret-guard` layer wraps session processes with `LD_PRELOAD`; the runtime holds the real↔fake map and guest env is fakes unless the process id is privileged. Default privileged: `service:opencode`, `harness:opencode`, `harness:claude`, `service:claude` (the Node ACP adapter spawns the Bun `claude`) — Bun `--compile` binaries with a static BoringSSL, so the wrap cannot rewrite their own TLS. Flue and Node MCP servers run on a dynamic libssl, so exec/stdio/`SSL_write` covers them and they stay unprivileged. No MITM proxy. `rig shell --raw-secrets` is real env, no preload.
- Compiled `rig` uses official Bun targets (`bun-linux-x64-baseline`, `bun-linux-arm64`, `bun-darwin-arm64`, `bun-darwin-x64-baseline`) so Linux loaders are FHS; never leave a `/nix/store` interpreter in the binary, and do not patchelf those portable Linux builds for NixOS.
- Flue `/v1/prompt` maps conversation-stream chunks onto ACP `updates` (thought, tool_call, tool_call_update, assistant text). The harness runner forwards a generic `updates` array and stays Flue-blind; ACP pushes those instead of dumping `{ output }` when the array is non-empty. Flue agent-server prompt failures should print the settlement `cause`, not only the `AgentRunError` wrapper stack.
- Local inventory is SQLite at `~/.local/share/rig/rigdb.sqlite` (`$XDG_DATA_HOME/rig/rigdb.sqlite`); pulled agents/layers and later local state share it. Product telemetry is reported with `@slopkit/analytics` to the hosted collector; the product-analytics panel is in its own repository and reads the remote collector DuckDB through the ingest API.

- **Attic cache.** `cache.slopkit.dev` holds the private cache `wito`; `nix-configs` `modules/nixos/attic-cache.nix` is the read side (substituter, netrc, public key `wito:0wzz23Jsu9tFndxTJlG6Cl95hFtO2lysdRdeEud8MxA=`) and `hosts/agentix/modules/attic-push.nix` the host push side. Projects publish flake builds through the `slopkit/attic-push` CI component (`$CI_SERVER_FQDN/slopkit/attic-push/publish@main`), which reads a masked `ATTIC_PUSH_TOKEN` with push rights on `wito`. Permissions live only in the token claims: a token minted without `--push wito` logs in and then fails at push, after the build. `atticadm` defaults to `server.toml` in the working directory, so name the server config explicitly and run it where the signing secret is: `k3s kubectl -n attic exec deploy/attic -- atticadm make-token -f /etc/attic/server.toml …`.
- **Autobahn packaging.** `gitlab:slopkit/autobahn` packages the synchronizer from its release tag (`package.nix`, lock read out of the source tree, `app`/`tray` features off). It is pinned rather than tracked: `rig acp-rsh` depends on Autobahn's `AUTOBAHN_SSH` hook and its `ssh` argv shape, so a version change that moves either needs the shim changed in the same breath. `install.sh` installs the same release next to rig, as `~/.local/bin/autobahn` (`RIG_AUTOBAHN_BIN`): upstream's static binary for the host (`AUTOBAHN_VERSION` plus one SHA-256 per asset, checked before the file is moved into place), not the nix build, because Autobahn copies its own executable into the session root. It skips an `autobahn` elsewhere on `PATH` and its own copy when that already reports the pinned version, and a failed download or hash mismatch only warns, since rig is installed by then. Bump `AUTOBAHN_VERSION` and the hashes together with `package.nix`.

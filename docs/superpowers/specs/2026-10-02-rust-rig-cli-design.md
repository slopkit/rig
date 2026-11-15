# Rust `rig` CLI Rewrite — Design

- **Date:** 2026-10-02
- **Status:** Draft for review
- **Worktree:** `.worktrees/rig-rust-rewrite` (branch `rig-rust-rewrite`, based on `main`)
- **Supersedes:** the "`rig` (CLI) is Bun/TypeScript" parts of `AGENTS.md`

## 1. Context

`rig` is the SlopKit Rig CLI: authoring, pulling/publishing layers and agents,
and talking to the runtime. Today it is ~10,500 lines of TypeScript across
`rig/src/lib` plus a 1,355-line dispatcher in `rig/src/index.ts`, compiled with
`bun build --compile` and shipped as four ~135 MiB binaries.

The CLI imports the TypeScript runtime **in process** (`runtime/src/listen.ts`,
`runtime/src/session-fs.ts`), uses `bun:sqlite`, `Bun.S3Client`, `wait-on`, the
`@slopkit/analytics` npm package, and a separate native analytics-collector
binary. None of that survives a move to a native Rust binary.

The runtime is a **separate product** and stays TypeScript/Bun in this work.

## 2. Goals and non-goals

**Goals**

- A single native Rust binary named `rig` that replaces the Bun CLI entirely
  (the Bun CLI is deleted once parity is reached).
- No Bun/Node prerequisite to run `rig`.
- Better UX: a coherent command tree, consistent flags/output, smaller binary,
  faster cold start.
- Full feature parity with today's commands. Do **not** drop commands to make
  the rewrite easier.
- Keep the Nix composition engine as the single source of truth: Rust never
  parses `default.nix` or reimplements layer/agent merge semantics.

**Non-goals**

- Rewriting the runtime in Rust. That is a future project; this design keeps the
  seam so it can drop in later.
- Preserving byte-compatible CLI output, flags, or on-disk CLI formats. There is
  no compatibility contract.
- Changing the Nix module system, materialize semantics, or the runtime HTTP
  API.

## 3. Decisions

| # | Decision | Rationale |
|---|----------|-----------|
| D1 | Full replacement; Bun CLI removed at parity | No users to migrate; keep one implementation |
| D2 | Runtime stays TypeScript; Rust never imports it | Separate product; avoids a second rewrite |
| D3 | Local runtime is a standalone Bun-compiled binary that `rig runtime` pulls on demand | Removes `bun` on PATH for users; supervisor just execs a binary |
| D4 | Single crate at `rig-cli/` (repo root), not a multi-crate workspace | User preference; split later only if a seam demands it |
| D5 | Rust-only stack: tokio, clap, reqwest+rustls, tokio-tungstenite, rusqlite (bundled), rcgen | No OpenSSL; static-friendly; predictable TLS |
| D6 | Linkage chosen per target by measured size and boot time (musl static candidate on Linux; macOS uses system libs) | Explicit size/boot UX goal |
| D7 | Darwin artifacts cross-built from Linux with an Apple SDK (osxcross) | Keeps the current CI topology (Linux runners) |
| D8 | Nix is reached only by shelling out (`nix eval` / `nix build`); JSON in/out | Inherited hard rule from `AGENTS.md` |
| D9 | Kind-aware ops are noun-first; ref-addressed ops stay top-level and kind-agnostic | Refs do not reveal agent vs layer until the card is read |
| D10 | No CLI-compat contract; runtime-consumed contracts stay unchanged | Runtime is a separate consumer of `rig.toml`, `secretspec.toml`, `rigdb.sqlite` |

## 4. Command surface

Rename/reorg rules: kind-aware operations live under a noun
(`agent`, `layer`, `session`, `runtime`). Operations addressed by an opaque ref
stay top-level and read the kind from the card. `agent/layer list` shows **both**
the local catalog and the pulled store by default.

```
rig version | rig help [cmd] | rig completion <shell>

# Authoring / catalog
rig workspace new [dir]
rig workspace update [--input NAME [--ref REF]] [--no-agents]
rig layer new <name>
rig agent new <name>
rig layer list [--catalog|--pulled] [--json]
rig agent list [--catalog|--pulled] [--json]

# Artifacts by ref (kind read from card)
rig inspect <ref|path> [--json]
rig pull <ref>
rig publish <ref|path> [--system SYSTEM]         # single image → S3/repo
rig publish --all <repo> [--tag TAG]…           # bulk catalog publish

# Layer wiring / removal
rig layer add <ref>
rig layer remove <name|image> [--force] [--runtime URL]
rig agent remove <name|image> [--force] [--runtime URL]

# Build
rig agent build <agent> [--harness opencode|claude] [--system SYSTEM]

# Registry housekeeping
rig repo remove <name|image> [--repo URL] [--dry-run]
rig card serve [--port N]

# Sessions
rig session create --agent <ref> [--name N] [--backend nix|firecracker]
                     [--prompt TEXT]
                     [--workdir-host P | --workdir-clone U | --workdir-persistent N]
                     [--workdir-ref R] [--workdir-depth N] [--runtime URL]
rig session list|get|suspend|resume [<name|id>] [--runtime URL]
rig attach <name|id> [--runtime URL]
rig shell  <name|id> [--script 'cmd;…'] [--runtime URL] [--raw-secrets]

# Runtime (local runtime is spawned/supervised)
rig runtime start [--port N] [--foreground|-f]
rig runtime restart | stop | status
rig runtime login <url> [--name N] [--token T]
rig runtime switch [name] | list

# Misc
rig secrets check <agent>
rig config analytics [on|off]
rig nuke --confirm
rig update
```

**`list` semantics.** Default: render a `Catalog` section (from the workspace
flake, via `nix eval`) and a `Pulled` section (from `rigdb.sqlite`). `--catalog`
and `--pulled` narrow to one. Outside a workspace, the catalog section is
omitted with a short note rather than erroring (the pulled section still works).
JSON shape: `{ "catalog": [...], "pulled": [...] }`.

**Workdir flags.** `--workdir-host`, `--workdir-clone`, and
`--workdir-persistent` are mutually exclusive; `--workdir-ref` and
`--workdir-depth` require `--workdir-clone`. `--workdir-depth` takes a commit
count and rejects a non-number: `0` fetches the full history (a reviewer needs
the merge base to diff an MR), and omitting it leaves the runtime default,
`RIG_CLONE_DEPTH` and then 1. The runtime omits `--depth` entirely for 0,
because git rejects `--depth 0`.

**`publish` absorbs `push`.** `push`'s targets are folded in: an image ref
publishes to its registry/S3, an explicit filesystem path publishes a
filesystem registry, and a named registry resolves through `rig.toml`. `--all`
keeps the single bulk-build path. There is no separate `push` verb.

**Tags are authoritative.** Single publish writes the ref's tag; `--all` writes
every `--tag` (default `latest`) and uses the first as the primary ref. The
unchanged check reads the published tag's `card.json`, and no publish implies
`@latest`.

**Cross-cutting conventions.** Global `--json`; global
`--color=auto|always|never` (default auto, TTY-detected); human text on TTY and
plain text when piped; `-v/--verbose`, `-q/--quiet`. Errors print
`error: <message>` plus optional `hint:` lines and exit 1; success exits 0.
`--runtime` / `RIG_RUNTIME_URL` stays the runtime override.

## 5. Architecture

Single Cargo project at the repo root:

```
rig-cli/
  Cargo.toml                 # binary crate named `rig`
  build.rs                   # bake RUNTIME_VERSION (runtime/package.json) and build metadata
  src/
    main.rs                  # sync entry; dispatch; trivial cmds never start tokio
    cli/                     # clap tree + thin per-command handlers (no business logic)
    core/                    # AgentRef/LayerRef/ImageRef/ArtifactKind, XDG paths,
                             #   config, RigError + context, Output model
    nix/                     # nix eval/build/materialize shell-out (JSON only)
    registry/                # catalog.json, pull/publish, NAR, S3/SigV4, card.json
    runtime/                 # HTTP+WS client, rcgen dev certs, local supervisor
    secrets/                 # secretspec
    cards/                   # card HTML build/serve
    analytics/               # telemetry HTTP (replaces @slopkit/analytics + collector)
  tests/                     # integration tests
```

Boundaries are enforced by folder plus `pub(crate)` visibility; each folder
exposes a small public API. A folder can later be promoted to its own crate
without changing call sites.

**Orchestration rule.** `rig-cli` holds no domain logic. `nix/` is the only
place that runs Nix, and only through `nix eval` / `nix build` against
`.#rig.catalog` / `.#agents-<name>` (per `AGENTS.md`). Materialize output stays a
Nix derivation; Rust never `cp`s store paths with `std::fs`.

**Error handling.** `RigError` (thiserror) in `core/` carries a context chain so
the CLI can reproduce today's `error: …` + hint formatting. Command handlers
return `Result`; `main` maps to an exit code.

**Startup.** `main` parses args synchronously and only constructs the tokio
runtime inside the commands that need async work. `version`, `help`,
`completion`, and `config` must not pay tokio startup.

## 6. Runtime integration

The runtime stays TypeScript. Rust never imports it. `runtime/` in the crate:

- **Supervisor.** `rig runtime start` (background or `--foreground`),
  `restart`, `stop`, `status`. Reproduces: dev TLS cert generation, pid/log
  files, `/healthz` polling, and recycling when `/healthz` `version` differs
  from the CLI's baked `RUNTIME_VERSION`.
- **Cert generation.** Port `scripts/gen-dev-certs.ts` to `rcgen`, writing to
  the existing `$XDG_CONFIG_HOME/rig/certs` (`RIG_CONFIG_DIR` override honored).
- **HTTP/WS client.** `reqwest` (rustls) for the control API; `tokio-tungstenite`
  (rustls) for attach and shell PTY WebSockets; `crossterm` for raw terminal
  mode and resize. Local self-signed certs are accepted only for localhost, as
  today.
- **Runtime binary acquisition (D3).** The CLI resolves `RUNTIME_VERSION`,
  looks for a cached runtime at
  `$XDG_CACHE_HOME/rig/runtime/<version>/rig-runtime-<os>-<arch>`, and otherwise
  downloads it from the same release host `install.sh` uses, verifying a
  checksum. Overrides: `RIG_RUNTIME_BIN` (explicit binary) and a dev fallback to
  `bun run runtime/src/server.ts` in a checkout. The supervisor only ever execs
  a `runtime` binary, so a future Rust runtime drops in unchanged.

`rig runtime __listen` disappears; it existed only for in-process re-exec.

## 7. Shared on-disk state

No CLI-compat contract, but the runtime consumes several of these; keep them:

- **Paths / env:** `$XDG_CONFIG_HOME/rig` (`RIG_CONFIG_DIR`), `certs/`,
  `runtimes.json`, `runtime.json`, `runtime.pid`, `runtime.log`;
  `$XDG_DATA_HOME/rig` (`RIG_DATA_DIR`) for `rigdb.sqlite` and `sessions/`;
  `RIG_CACHE_DIR`. Keep `RIG_*`/`KIT_*` aliases where the runtime reads them.
- **`rigdb.sqlite`:** open with `rusqlite`, set a `busy_timeout`, and read/write
  only the CLI-owned `images` / `units` tables with the **existing schema**.
  Leave the runtime-owned `sessions` table untouched.
- **`rig.toml` / `secretspec.toml`:** unchanged formats (runtime and secretspec
  consume them).

## 8. Packaging and distribution

- **Artifact names stay:** `rig-linux-x64`, `rig-linux-arm64`,
  `rig-darwin-arm64`, `rig-darwin-x64`.
- **New artifacts:** `rig-runtime-linux-x64|arm64`, `rig-runtime-darwin-arm64|x64`
  (Bun `--compile` of `runtime/src/server.ts`). The runtime's transcript assets
  must be embedded or shipped alongside.
- **Removed artifacts:** `rig-analytics-collector-*` (telemetry is plain HTTP).
- **Linkage (D6):** chosen per target by measuring stripped size and cold start.
  Leading candidate is `x86_64/aarch64-unknown-linux-musl` static with rustls
  and `webpki-roots`; macOS links system libraries. TLS roots: prefer native
  certs where the target has them, fall back to `webpki-roots`. If musl static
  wins, the NixOS FHS wrapper in `install.sh` can be dropped for Linux.
- **CI:** replace the `bun --compile` CLI job with cargo cross-builds (Linux via
  `cargo-zigbuild`; Darwin via `osxcross`), publish the runtime binaries, and
  keep `install.sh` and the GitLab generic-package layout. `install.sh` keeps
  its shape; the CLI no longer needs Bun, and nix-portable logic stays for
  builds.
- **Release profile:** `lto = "fat"`, `codegen-units = 1`, `strip`, and
  `panic = "abort"`; `opt-level` chosen by measurement. Record size and
  `hyperfine` boot numbers in the ADR.
- **Smoke test:** update `scripts/test-rig-vms.sh` (QEMU, Ubuntu) for the Rust
  binary; keep the existing guarantees.

## 9. Testing

- **Unit:** `core` (refs, config, paths, error formatting), `registry` (catalog
  parse, ref handling), `runtime` (client, supervisor decision logic), `nix`
  (argument construction).
- **Integration:** a stub runtime over HTTP/WS (axum or wiremock) for
  `session`/`attach`/`shell`; a fake S3 or SigV4 test vectors for publish;
  temp-dir XDG homes for state.
- **Nix:** existing flake `checks` remain and stay independent of the Rust tree;
  `bun run test:nix` keeps passing. Add `cargo test` and `cargo clippy` to CI.
- **TS tests:** port those that assert real behavior; retire those that tested
  the Bun implementation.

## 10. Migration phases

Each phase lands at feature parity for its commands, with tests.

0. **Scaffold:** `rig-cli/` crate, clap tree skeleton, `Output`/global flags,
   `version`, `help`, `completion`; CI cross-builds the four CLI artifacts.
1. **Runtime:** `rig runtime *`, supervisor, cert generation, runtime-binary
   acquisition. Foundation for sessions.
2. **Sessions:** `rig session *`, `attach`, `shell` (HTTP + WS PTY).
3. **Registry read:** `pull`, `inspect`, `layer/agent list` (both sections),
   `layer add`; rusqlite image index; catalog via `nix eval`.
4. **Build/publish:** `agent build`, `publish`, `repo remove`, `card serve`;
   `nix build` + NAR + S3/SigV4.
5. **Remaining:** `workspace/layer/agent new`, `secrets check`, `config`,
   `nuke`, `update`, analytics, completion.
6. **Cutover:** packaging/CI/install.sh, new ADR, update `AGENTS.md`, delete
   `rig/` and its Bun tests.

## 11. Risks and open questions

- **Darwin cross-compile (D7):** `osxcross` needs an Apple SDK provisioned in
  CI. Decide the exact image/toolchain during planning; this is the top
  packaging risk.
- **Standalone runtime binary:** verify Bun `--compile` embeds the transcript web
  assets and that dev certs / data paths behave outside the container.
- **`secretspec` crate:** confirm the Rust crate's version and API match the npm
  `secretspec@0.20.0` behavior; otherwise shell out to the binary.
- **`rigdb.sqlite` concurrency:** confirm `rusqlite` and `bun:sqlite` coexist
  under `busy_timeout` and WAL/journal settings.
- **Size:** `rusqlite` bundled + rustls + tokio + reqwest + clap may need feature
  trimming to hit the size goal; measure early (phase 0).
- **Analytics schema:** the event catalog lives in the `rig-analytics` repo;
  Rust must emit the same events/metrics that the collector dropped.
- **Card HTML:** porting `card-html.ts` (697 lines) — pick a template engine
  (e.g. minijinja/askama) and keep the produced pages equivalent.
- **DNS/CA on musl:** confirm name resolution and trust roots for the static
  Linux build before committing to musl.

## 12. Documentation impact

- New ADR: `docs/adr/2026-10-02-rust-rig-cli-adr.md` (Rust CLI, Bun removed,
  runtime spawn/download model, linkage by measurement, Darwin via osxcross).
- Update `AGENTS.md`: three-projects table says `rig` is Rust; remove/replace the
  "Thin CLI — TypeScript" wording; update the Bun-compile/install.sh learned
  preferences; keep the runtime version-bump rule
  (`runtime/package.json` → `/healthz`).

## 13. As built: nix invocation is `rig-nix` (5ebf7c2, merge `fef5963`)

Section 5 assumed `nix/` would be a folder inside `rig-cli`, promotable to a crate
"without changing call sites" later. It did not stay a folder, and it did not stay
where it landed: nix left `rig-core` too. `runtime-rs/crates/rig-nix` is a member of
the `runtime-rs` workspace, and `rig-core`, `rig-runtime-core`, and `rig-cli` each
name it in their `Cargo.toml` (`rig-cli` by path into `../runtime-rs/crates/rig-nix`).

The crate is thirteen files under `runtime-rs/crates/rig-nix/src/`. After the
task described under [One command line](#one-command-line-71ab9f1-merge-88) it is
3,635 lines:

| Module | Holds |
|---|---|
| `bin`, `build`, `cache`, `eval`, `narinfo`, `prefetch`, `process`, `source` | moved out of `rig-core/src/nix/` with their bodies intact — which binary, which argv, how a failure reads, how `nix eval` JSON becomes rig's catalog types, the binary-cache narinfo format, `rnix` source inspection |
| `system` | the pure half of the old `rig-core/src/core/nix_system.rs`: `NIX_SYSTEMS`, `NixSystem`, `parse_nix_system`, `host_nix_system` |
| `tls` | `pem_fragments` (the CA files and env anchors) and `apply_nix_tls` (the bundle a nix child is pointed at, keyed by the cache directory it writes under) |
| `command` | the one spelling of a nix command line (`prefix`, `local_prefix`) and the one spawn (`run`, `configure`) — see below |
| `error` | `Error { message, hint }` with the same `format()` the CLI prints |

Three things stayed in `rig-core`, because they name rig's model rather than nix:
`merge_card_systems`, `seed_systems`, and `try_closure_for_system` in
`core/nix_system.rs` (they are about `ArtifactCard`); the `CertificateDer` list in
`core/tls.rs` that rustls consumes, built from `rig_nix::tls::pem_fragments`; and one
`impl From<rig_nix::Error> for RigError` in `core/error.rs`, so a call site above the
crate keeps `?` on a nix call without naming the crate's type.

The dependency runs one way. `rig-nix` depends on `serde`, `serde_json`, `regex`,
`rnix`, and `rowan`, and on no rig crate — changing a nix command line no longer
means reasoning about `rig-core`'s dependency tree. In the other direction,
`rig-runtime-core` now reads `rig_nix::system::host_nix_system` instead of
`rig_core::core::nix_system::host_nix_system`, so the second crate that needs nix
stops depending on the first crate's private module layout.

No shim was kept. `rig-core/src/nix/` and `rig-cli/src/nix/mod.rs` (a re-export of
eight modules, declared as `mod nix` in `rig-cli/src/main.rs`) are deleted, and every
caller spells `rig_nix::…` — `rig_nix::bin::resolve_nix`, `rig_nix::eval::eval_agent`,
`rig_nix::cache::copy_to_cache`, `rig_nix::source::declare_flake_input`. `grep -rn
"crate::nix\|rig_core::nix" --include=*.rs .` returns no lines.

**No output changed.** argv, the `error: …` / `hint: …` text, and the JSON rig reads
are the same strings. The one place a type crossed the boundary is the flake-output
kind: the crate answers the name it was given (`flake_output_kind` returns
`Some("agent")` / `Some("layer")`) and `ImageKind::from_name` in
`rig-core/src/core/image_ref.rs` maps it back, because the crate does not know rig's
types. `eval_local_path` takes that name and refuses any other with
`unknown flake output kind '<kind>' (expected agent or layer)` — a message only
reachable from a caller that passes a name the CLI never builds, since `inspect`
branches on `ImageKind` first. That is also why `CHANGELOG.md` gains no entry.

### One command line (71ab9f1, merge !88)

Thirteen call sites spelled the experimental-feature sentence in three shapes and
eleven built their own `Command`, so four inherited the CA bundle rig hands nix
and seven did not. `command` replaced both:

- `prefix(nix)` — the binary, then `--extra-experimental-features nix-command
  --extra-experimental-features flakes`, two flag tokens per sentence so the
  prefix is a flat list that splices into any argv. Nix treats two tokens and one
  `"nix-command flakes"` token the same; the bytes moved, the behaviour did not.
- `local_prefix(nix)` — the same with `nix-command` alone. Only `path-info`
  against a local store root and `hash path` on a local path qualify; the
  narrower form is a named export so it reads as a decision.
- `run(argv, cache_dir, cwd)` — the one spawn, and the only place
  `tls::apply_nix_tls` is applied. `configure` builds the child unstarted for a
  caller that pipes to it.

A call site appends its subcommand to a prefix and hands the result to `run`;
nothing else in the tree names a flag. Every argv is a pure builder a test calls
without a process.

Two behaviour notes ride with it. The bundle write is memoized per cache
directory, so a process holding two directories gets one bundle each instead of
the second reading the first; an operator's non-empty `NIX_SSL_CERT_FILE` still
wins, and an unwritable bundle leaves the variables unset rather than stopping the
child. And publish's locked-input prefetch now returns `Result<Option<PathBuf>>`:
`Ok(None)` is "nothing remote to fetch" and still falls through to the eval
export, while a fetch that ran and failed reports the layer, the ref as the lock
holds it, and nix's output. Collapsing the second into `.ok()?` is what used to
turn a certificate failure into "layer '<name>' source directory is missing;
cannot publish a flake archive".

### Stale references, left as written

- Section 5 of this document (`nix/` under `rig-cli/src/`, "Single Cargo project at
  the repo root") predates the two-workspace tree. The Rust code now lives in
  `rig-cli/` and `runtime-rs/crates/{rig-core,rig-nix,rig-runtime-core,rig-runtime}`.
- `2026-09-02-nix-binary-cache-images-design.md` line 64 links
  `runtime-rs/crates/rig-core/src/nix/cache.rs`; that file is now
  `runtime-rs/crates/rig-nix/src/cache.rs`.
- `docs/superpowers/plans/2026-10-02-rust-rig-cli-phase-{2,4,5}-*.md` still create
  `rig-cli/src/nix/*.rs` and `rig-cli/src/core/nix_system.rs`. Those are each plan's
  own file list, not a description of the current tree.

### Docs still to update

`AGENTS.md` (not edited by this role): the "Repo layout (monorepo)" tree still shows
`rig/` and `runtime/` with Bun, and the eval-path row and rule 1 name
`rig/src/lib/nix-eval.ts` as the wrapper. The Rust wrapper for `nix eval` is
`runtime-rs/crates/rig-nix/src/eval.rs`; the layer/agent declarations rule itself is
unchanged.

## 14. As built: one command line for nix (71ab9f1, merge `93e73d1`)

Section 13 records the move out of `rig-core`. This one records what the crate does
about the command line itself, which the move left where it found it: thirteen call
sites spelled the feature sentence in three shapes, and eleven of them built their
own child, so four inherited the CA bundle rig hands nix and seven did not.

`runtime-rs/crates/rig-nix/src/command.rs` owns all of it — the crate is now
thirteen files and 3,635 lines. It exposes seven public items, and a call site
appends its subcommand and arguments to a prefix and hands the result to the spawn:

| Item | Holds |
|---|---|
| `prefix` | the binary, then `--extra-experimental-features nix-command --extra-experimental-features flakes` |
| `local_prefix` | the same with `nix-command` alone, for a command that has never needed the flake machinery |
| `cache_dir` | the directory the CA bundle is written under: `$RIG_CACHE_DIR`, else `$KIT_CACHE_DIR`, else `$XDG_CACHE_HOME/rig`, else `~/.cache/rig` — the same directory `Paths::from_env().cache_dir()` gives |
| `run` | the one spawn: `configure`, an optional working directory, then `output()`. A failure to start nix is this crate's error; a non-zero exit is the caller's to word, from `process::failure_detail` |
| `configure` | the child before it starts, TLS env already applied. `run` is its only production caller; the tests build it to read the child's environment, so a caller that wants a pipe starts here rather than at `run` |
| `flake_update_argv` / `FlakeUpdate` | the one `nix flake update`/`lock` builder. `FlakeUpdate`'s `target`, `input` and `reference` select among the shapes the CLI used to spell at its call sites: `update` with no argument, `update <input>`, `update <flake-path>`, and `lock <flake-path> [--override-input <input> <ref>] --update-input <input>` |

The builders are pure functions: they take a nix binary path and return argv, so
their tests need no nix binary. Every call site in the tree passes
`command::cache_dir()` to `run`; a caller carrying its own directory passes that
instead.

`grep -rn "extra-experimental-features" --include=*.rs rig-cli/src runtime-rs/crates`
returns 17 lines, all of them in `command.rs`; the four `scripts/` hits are shell, not
rig. `path-info` against a local store root (`rig-runtime-core/src/sessions.rs`) and
`hash path` on a local path (`rig-cli/src/registry/publish.rs`) take `local_prefix`,
so the narrower spelling is a decision a reader finds rather than a flag list
assembled at the call.

**Bytes changed in four argv, and only those.** `build_out_path`, `copy_to_cache`,
`copy_from_cache`, and the runtime's store copy passed `"nix-command flakes"` as one
token and now pass two. Nix treats the two spellings the same; the second keeps the
prefix a flat list that splices into any argv and greps as one string. The other
seven invocations keep their bytes.

**The TLS env has no opt-out.** `apply_nix_tls` takes the cache directory as an
argument instead of reading one, and the directory is read inside this crate:
`command::cache_dir()` resolves `$RIG_CACHE_DIR` → `$KIT_CACHE_DIR` →
`$XDG_CACHE_HOME/rig` → `~/.cache/rig`, and every call site passes the result in.
The bundle write is memoized per directory, so a process that uses two cache
directories gets one bundle each rather than the second caller reading the first
one's. An operator's non-empty `NIX_SSL_CERT_FILE` wins and the child is left
alone; a bundle that cannot be written leaves both variables unset and the child
still starts.

**A captured child still says what went wrong.** `run` captures the child's output
instead of inheriting stderr, so the runtime's store copy — which used to let nix
write to the operator's terminal — logs the failure itself:
`nix copy into the session store failed: <detail>` from `ensure_store_nix` in
`rig-runtime-core/src/session_fs.rs`, with the detail coming from either a non-zero
exit's stderr/stdout or a failure to start nix.

**Publish stopped swallowing.** `prefetch_locked_layer_input` answers
`Result<Option<PathBuf>>`, and the two arms answer different questions. `Ok(None)` —
no lock, no node for this layer, a `path` node that is not on this disk — falls
through to publishing the layer from its eval export, as before. `Err` — nix missing,
a non-zero exit, output that is not the prefetch JSON, no store path, a store path
without a `flake.nix` — is a fetch that ran and failed, and reads
`layer '<name>' cannot be published: could not fetch its locked input '<url>': <detail>`
with nix's own output in `<detail>`. The quoted value is the lock node's `url`, or
`github:<owner>/<repo>/<rev>` assembled from the node's three fields when it has
none — not a ref. Such a URL can embed a token, and that text reaches the operator's
stderr only: never a card, an archive, or a request. The old `.ok()?` turned every
one of those into `source directory is missing; cannot publish a flake archive`,
which is how a certificate failure got read as a layer with no source.

`CHANGELOG.md` gains two entries for this one, because both outcomes are visible to an
operator; section 13's "no output changed" described the move, not this.

# Remove the Bun `rig` CLI (cutover) — Plan

- **Date:** 2026-10-03
- **Status:** Planned (publish path already switched to the Rust CLI)
- **Spec:** [`docs/superpowers/specs/2026-10-02-rust-rig-cli-design.md`](../specs/2026-10-02-rust-rig-cli-design.md)
- **Branch:** `rig-rust-rewrite`

## Goal

Delete the Bun/TypeScript `rig` CLI (`rig/`) once nothing depends on it, leaving
the Rust CLI (`rig-cli/`) as the only `rig`, and keep the TypeScript runtime
(`runtime/`) working. The source is kept in-tree until this plan executes.

## What is already done

- The Rust CLI covers every command and is published as the release artifact
  (`publish-cli` now builds `rig-cli` + the runtime; see `.gitlab-ci.yml`).
  The old `bun --compile` publish path is gone.
- `install.sh` no longer downloads the separate analytics collector (the Rust
  CLI emits telemetry in-process).
- Release artifacts: `rig-linux-x64|arm64` (static musl), `rig-darwin-arm64|x64`
  (zig Mach-O), and `rig-runtime-<target>.gz` keyed by the release version, with
  a checksum of the uncompressed binary. The CLI bakes
  `…/packages/generic/rig-runtime/<version>`.

## The blocker: `runtime/` imports TS from `rig/src/lib`

`runtime/src` imports **28 files** from `rig/src/lib` at bundle time (Bun
`--compile` walks them). Deleting `rig/` before relocating them breaks the
runtime build. The closure:

```
analytics-client.ts      analytics-config.ts     analytics-lifecycle.ts
analytics-sanitize.ts    analytics-types.ts      avatar.ts
card.ts                  env.ts                  errors.ts
image-ref.ts             local-images.ts         nar-cache.ts
nix-bin.ts               nix-cache.ts            nix-copy-progress.ts
nix-eval.ts              nix-system.ts           paths-safe.ts
pull-image.ts            realize-image.ts        registry.ts
resolve-agent.ts         runtime-client.ts       runtimes.ts
s3-repo.ts               session-secrets.ts      transfer.ts
xdg.ts
```

None of these import `runtime/src` or any `rig/src` file outside this set, so the
set is self-contained and can move as a unit.

`runtime/tests/image-outputs.test.ts` also imports
`../../rig/src/lib/pull-image.ts` (a type only).

## Tasks

### Task 1 — Relocate the shared TS modules

- Move the 28 files to `runtime/src/shared/` (same file names, same relative
  imports among themselves stay `./x`).
- Update the runtime importers of `rig/src/lib/*` to `../shared/*` (or `./shared/*`
  depending on depth): `runtime/src/analytics.ts`, `agent-source.ts`,
  `image-outputs.ts`, `progress.ts`, `routes/webhooks.ts`,
  `triggers/secrets.ts`, and any others found by `rg "rig/src/lib" runtime/src`.
- Update `runtime/tests/image-outputs.test.ts`'s type import.
- Delete now-unused CLI-only modules only after the runtime no longer references
  `rig/src/lib`.
- Verify: `bun install --frozen-lockfile`, `bun build --compile runtime/src/server.ts`,
  `bun test runtime/tests`.

### Task 2 — Retire the Bun CLI tests and scripts

- `rig/tests/**` are deleted with the CLI. Before deleting, confirm the behaviour
  they cover is represented in the Rust suite (`rig-cli/tests/`, 348 tests) or a
  Nix flake `check`; port anything still unique.
- Move `rig/src/lib/release-version.ts` (used by `scripts/bump-version.ts`) to
  `scripts/` or the shared package, and update `scripts/bump-version.ts`.
- Update/replace scripts that reference `rig/src`: `scripts/compile-rig.ts` and
  `rig/src/lib/compile-rig.ts` (delete), `scripts/gen-dev-certs.ts`
  (imports `rig/src/lib/xdg.ts`), `scripts/e2e-verify.ts`,
  `scripts/run-deepwriter.sh`.
- Root `package.json`: remove `"rig"` from `workspaces`; drop/repoint the `rig`,
  `test:rig`, `compile:rig`, and `test` scripts (keep `runtime` and `client`).
- `Dockerfile`: remove the `COPY rig/package.json rig/` line and any `rig/`
  workspace install step.

### Task 3 — Delete `rig/`

```bash
git rm -r rig
```

Then `bun install` to refresh the lockfile without the `rig` workspace.

### Task 4 — Documentation

- New ADR `docs/adr/2026-10-03-rust-rig-cli-adr.md`: the CLI is Rust; the Bun
  CLI is removed; the runtime stays TS and owns the relocated `runtime/src/shared`
  modules; the runtime is spawned/downloaded, not embedded; artifact + linkage
  decisions (static musl on Linux, zig-crossed Mach-O on macOS; measured size/boot);
  `keyring` is disabled on macOS.
- Update `AGENTS.md`: three-projects table (`rig` = Rust); remove the
  "Thin CLI — TypeScript" rule (Rust orchestrates via `nix eval`/`nix build` under
  the same one-eval-path rule); update the Bun-compile / `install.sh` learned
  preferences (no Bun for the CLI; artifacts unchanged in name; drop the analytics
  collector; keep nix-portable for builds); note `runtime/src/shared` as the
  runtime's shared library location.

### Task 5 — Cleanup

- Remove the now-unused CI jobs/artifacts and variables for the old Bun CLI
  (`rig-analytics-collector-*`, `RIG_ANALYTICS_COLLECTOR_URL`).
- Remove `patches/` entries that only patched the Bun-setup of `secretspec` if no
  longer used by the runtime image build.
- Refresh `docs/`, `CONTEXT.md`, and the roadmap references to "CLI is Bun".

## Non-goals

- Rewriting the runtime in Rust. It stays TypeScript; only the CLI changes.
- Changing the runtime HTTP/attach contract or the on-disk session layout.
- Preserving Bun-CLI output/behaviour — there is no compatibility contract.

## Verification

- `cargo test --manifest-path rig-cli/Cargo.toml`, clippy `-D warnings`, fmt.
- `bun test runtime/tests` and `bun build --compile runtime/src/server.ts`.
- `nix flake check` / `bun run test:nix`.
- A live smoke: install the published CLI, `rig pull`, `rig runtime start`,
  `rig session create`, `rig attach`.
- CI default-branch publish produces all four CLI artifacts, all four runtime
  `.gz` artifacts, and `install.sh`.

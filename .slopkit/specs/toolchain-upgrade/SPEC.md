# Toolchain upgrade for rig runtime and CLI, with measured compile times

Status: draft, 2026-10-09

## Brief as typed

> Please upgrade rust toolchain for rig runtime and CLI. Compare conpile times and post results.

## What this repo actually builds with

There is no Rust here. No `Cargo.toml`, no `rust-toolchain.toml`, no `cargo` in `.gitlab-ci.yml` or `Dockerfile`. `rig/` and `runtime/` are Bun and TypeScript. The only Rust-derived thing we touch is the prebuilt `secretspec` NAPI addon, which `patches/secretspec@0.20.0.patch` routes to the published platform packages. We do not compile it.

Bun builds both. It is pinned in five places:

| File | Pin |
|---|---|
| `.gitlab-ci.yml` `.install_bun` | reuse check greps `'1.4.0'`; installer runs `bash -s bun-v1.4.0` |
| `Dockerfile` | `ARG BUN_VERSION=1.4.0` |
| `devenv.nix` | `bunVersion = "1.4.0"`, plus one `fetchurl` hash per system (darwin arm64, linux arm64, linux x64 baseline) |
| `package.json` | `engines.bun: ">=1.4.0"` |
| `README.md` | "Bun 1.4.0 (pinned in devenv.nix)" |

That is the toolchain a bump has to move. If "rust" points at another repository, or if this MR was meant to carry the secretGuard spec (the branch is `feat/secret-guard`), say so and I will rewrite this file.

## Why it is worth doing

The pin is copied five ways. CI can patchelf-prepare one Bun while the image bakes another and nothing complains. And we have no baseline, so nobody knows what a bump costs in `bun install`, `bun test`, the transcript build, or the four-target `bun build --compile` for `rig`.

## Work

1. Collapse the CI literals. The three `1.4.0` strings in `.install_bun` become one `BUN_VERSION` variable. `devenv.nix` keeps its own copy, since Nix cannot read a CI variable; the README line says which version it is, and a small test asserts the four files agree so the next bump cannot drift.
2. Bump to the chosen version across the five sites, including the three `devenv.nix` zip hashes (`nix-prefetch-url` per system).
3. Keep CI green: tests, `test:nix`, transcript build, and `publish-cli` with its FHS interpreter check and its "compiled rig can still load the secretspec addon" check.
4. Measure before and after, same host, same runner tag:
   - `bun install --frozen-lockfile --os '*' --cpu '*'`, cold and warm `node_modules` as separate rows
   - `bun test rig/tests runtime/tests client/tests`
   - `bun run build:transcript`
   - `bun run compile:rig` (all four targets)
   - host `bun build --compile --bytecode --format=esm ./rig/src/index.ts`
   Median of at least three runs each, wall-clock seconds, commands quoted verbatim.
5. Post the results, with a keep or revert verdict.

Two Bun versions run side by side without fighting: install each into its own `BUN_INSTALL` directory and call `$BUN_INSTALL/bin/bun` directly. Do not measure inside a job that also runs nix eval; runner load swamps the difference.

## Not in scope

- Rust. Nothing to upgrade here.
- Changing the published binary targets, the FHS interpreter rewrite, or the patchelf step beyond what the bump needs.
- Compiled-binary startup benchmarks, beyond what the existing `"$hostbin" help` check already runs.
- Republishing registries or bumping `runtime/package.json`. A Bun bump should not touch the supervisor contract.

## Done means

- `BUN_VERSION` exists once per file family, the reuse check compares that variable instead of the literal, and the drift test passes.
- CI green on the MR, `publish-cli` assertions included.
- Comparison table committed with raw commands, median numbers, both versions, host, and date.
- MR comment with the delta and a verdict: keep or revert.
- A regression of 20% or more on any command, or any changed binary shape check, gets a revert or a named follow-up instead of a silent bump.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: five pin locations, one measurement run, one short report. No epic.

## Open questions

1. Bun or Rust? I found no Rust toolchain in this repo, no Rust branch here, and no project under `slopkit/` that builds rig runtime and CLI in Rust. Confirm Bun, or name the repo and component.
2. Which version? Latest stable when the work starts, or one you already picked?
3. Where do the numbers land? MR comment only, or also a note under `docs/superpowers/research/`?
4. Scope: runtime image (`Dockerfile`) and CI both, or CLI and CI only?

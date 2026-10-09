# SPEC — Toolchain upgrade for rig runtime and CLI, with measured compile times

Status: draft (2026-10-09)

## Brief (verbatim)

> Please upgrade rust toolchain for rig runtime and CLI. Compare compile times and post results.

## Reality check before sizing

There is no Rust toolchain in this repo:

- No `Cargo.toml`, no `rust-toolchain.toml`, no `cargo` in CI or `Dockerfile`.
- `rig/` and `runtime/` are Bun + TypeScript. `client/` and `runtime/web-transcript` build with Bun too.
- The only Rust-derived artifact is the prebuilt `secretspec` NAPI addon, which we consume through `patches/secretspec@0.20.0.patch` — we do not build it.

The toolchain that actually builds rig runtime and the CLI is **Bun**, pinned to
**1.4.0** in three places and loosely in a fourth:

| Where | Pin |
|---|---|
| `.gitlab-ci.yml` `.install_bun` reuse check | `bun --version` must equal `1.4.0` |
| `.gitlab-ci.yml` installer call | `bash -s bun-v1.4.0` |
| `Dockerfile` | `ARG BUN_VERSION=1.4.0` |
| `package.json` | `"engines": { "bun": ">=1.4.0" }` |

**Assumption (question 1 below):** "rust" is a slip for the Bun toolchain, and the
work is: move that pin forward, single-source it, and measure compile/build times
before and after. If "rust" points at a component in another repo, or at this
MR's branch subject (`feat/secret-guard`), say so — the subject of this spec
changes and none of the below applies.

## Problem

The Bun pin is duplicated across CI and the runtime image, so a version bump is
error-prone and can silently drift (CI patchelf-prepares one version, the image
bakes another). Nothing records what a version bump costs: `bun install`,
`bun test`, the transcript build, and the four-target `bun build --compile` of
`rig` are the slow steps in every pipeline, and we have no baseline to compare a
candidate version against.

## Goals

1. One source of truth for the Bun version, used by the CI `before_script`, the
   installer call, and the `Dockerfile`.
2. Pin moved to the chosen version, with CI green end to end.
3. Before/after numbers, same runner class, for:
   - `bun install --frozen-lockfile --os '*' --cpu '*'`
   - `bun test rig/tests runtime/tests client/tests`
   - `bun run build:transcript`
   - `bun run compile:rig` (all four targets)
   - host `bun build --compile --bytecode --format=esm ./rig/src/index.ts`
4. Results posted on the MR, with the raw commands and the runner tag.

## Non-goals

- Any Rust work: there is nothing here to upgrade (see reality check).
- Changing portable-binary targets, the FHS interpreter rewrite, or the patchelf
  story beyond what the version bump itself requires.
- Benchmarking compiled-binary runtime performance, except for startup numbers
  that come free with the existing `"$hostbin" help` check.
- Republishing registries, bumping `runtime/package.json` (no supervisor contract
  change is expected from a Bun bump).

## Acceptance criteria

- [ ] Version appears once in CI (a `BUN_VERSION` variable) and once in the
      `Dockerfile`; the `.install_bun` reuse check compares against it instead of
      the literal `1.4.0`; `package.json` `engines.bun` matches.
- [ ] `publish-cli`'s existing assertions still pass on the new version: the
      Linux binary interpreter is FHS, and the compiled `rig publish` reaches
      argument parsing without the secretspec addon error.
- [ ] Test jobs (`test`, `test:nix`, client and transcript builds) green.
- [ ] A results note is committed (see question 3) with, for each command and
      each version: median of ≥3 runs, machine/runner tag, date, Bun version.
- [ ] MR comment with the delta table and a one-line verdict: keep the bump or
      revert the pin.
- [ ] If any measurement regresses by ≥20%, or any compile-output shape check
      changes, the verdict is revert (or a documented follow-up) rather than a
      silent bump.

## Measurement rules

Comparisons are only meaningful on the same runner class (`tags: nix`) with a
warm `~/.bun` and a warm `node_modules` for the reused-run case, so state that
per row. `bun install` runs cold (`rm -rf node_modules`) and warm; they are
different rows. Report wall-clock seconds, not impressions.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: two pin files plus a measurement run and a short report; no
  subsystem or contract work, so no epic.

## Open questions

1. **Rust or Bun?** This repo has no Rust toolchain. Confirm the Bun reading, or
   name the repo/component that really has the Rust toolchain.
2. **Target version:** latest stable at the time of work, or a specific version
   you already picked?
3. **Where do the numbers land?** MR comment only, or also a note at
   `docs/superpowers/research/2026-10-09-bun-toolchain-compile-times.md`?
4. **Scope:** both the runtime image (`Dockerfile`) and CI, or the CLI/CI path
   only?

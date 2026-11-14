---
mr_iid: 84
---
# One place that spells a nix command

## Problem

Every nix invocation rig makes is spelled by hand, and the preamble that turns
the features on has four spellings in 13 places across three crates.

| Spelling | Sites |
|---|---|
| `--extra-experimental-features nix-command --extra-experimental-features flakes` | 7 |
| `--extra-experimental-features "nix-command flakes"` | 4 |
| `--extra-experimental-features nix-command` | 2 |

Two more differences sit on top of that. Some sites build a `Vec<String>` and
some pass an inline slice, so a helper cannot simply replace the list. And of
the six places that spawn `nix`, four apply `core::tls::apply_nix_tls` and
`rig-cli`'s publish runner does not. That is not a decision anyone made:
`rig publish` prefetches a locked `git+https://` layer input through that
runner, on a host whose Nix has no CA bundle of its own, and the failure lands
as "could not lock layer" rather than as a TLS problem. The same file's direct
`nix hash path` call skips the env too.

Who pays: whoever next needs a feature flag (say `dynamic-derivations`, or the
day flakes stop needing one) edits 13 sites and finds the missed one when a
publish fails on someone else's machine. A new nix call is written by copying
the nearest one, so the count grows.

## Target structure

`rig-core` owns how rig runs nix, in one module with three parts:

- The feature set rig needs from `nix`, named once. One spelling, chosen in the
  plan (two tokens or one, they are equivalent to nix).
- An argv builder that starts every command with the nix binary and that
  feature set, so a call site appends only its subcommand and its arguments.
  Sites that need less than the full set say so in one word at the call, and
  the plan records why each does.
- A runner that spawns the argv, applies the TLS env, and turns a failed status
  into the caller's label plus `failure_detail`.

`rig-cli` and `rig-runtime-core` call these. No crate outside the module spells
`--extra-experimental-features`.

## Why the current shape blocks change

A flag is a wire to Nix, not a local choice. Today adding one means finding
thirteen literals, and the compiler has nothing to say if you miss one. The TLS
env is the same story with a worse symptom, because the gap is already live and
only shows up as an unrelated error message on a machine that is not CI.

## Migration order

Each step compiles and ships on its own. The argv tests that pin exact bytes
already exist at the sites that have them, and they are the safety net; no step
changes an argv without a test saying so.

1. Add the module and move the four `rig-core` spellings onto it.
2. Move `rig-cli`'s three, then `rig-runtime-core`'s two.
3. Collapse the runners. The five differ in label wording (`failed:` against
   `:`) and one returns stdout. Pick one wording, keep the return types at the
   callers, and update the tests that assert the message.
4. Decide the TLS gap: give publish's prefetch the env the other four have, and
   the direct `nix hash path` call too (it is local, so the env is harmless).
   If the decision is to keep the gap, say why in the runner's doc and close the
   item.

## Risks

- Pinning tests assert literal argv at six sites. They are the reason this is
  safe, and they must be read before the first step: a test that was written
  against a spelling change would hide the change it was meant to catch.
- One spelling change (`nix-command flakes` as one token) is invisible to the
  tests that use the inline slice form, because those spell out the same tokens
  inside an assertion. Converting the inline slice sites first, then the
  `Vec<String>` sites, keeps each diff readable.
- `rig-runtime-core` uses nix for local store queries (`path-info`, `copy`).
  Those are the sites that plausibly want less than the full feature set, so
  step 2 is where the opt-out word earns its place.

## Non-goals

- No new nix capability, no evaluation semantics change.
- No wrapper around `nix build` beyond the argv and the spawn. This is not the
  place to move materialize logic.
- No change to `nix` binary resolution (`resolve_nix` already has one owner).
- No folding of `run_nix_json`'s return type into pull's `run_nix`; only the
  spawn and the message.

## Acceptance criteria

- One place in the tree names `--extra-experimental-features`.
- Every nix invocation carries the same feature set unless the site opted out,
  and each opt-out carries a stated reason.
- Every spawn of `nix` applies the TLS env, or documents why not.
- argv output at each site is unchanged except where this spec records a
  deliberate change, and the tests that pin argv still assert the same bytes.
- Failure messages keep their label and their `failure_detail` output.

## Proof

`cargo clippy --all-targets -- -D warnings`, `cargo fmt --all -- --check` and
`cargo test` for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml`, plus a review
check that no literal survives outside the module:

    rg --glob '*.rs' --glob '!**/nix/**' 'extra-experimental-features'

---
mr_iid: 84
---
# One place that spells a nix command

## Problem statement

Rig shells out to `nix` from 11 places in three crates, and 13 places spell the
sentence that turns the features on. Nobody wrote that sentence twice on
purpose. Each one was copied from the nearest call.

| Form | Sites |
|---|---|
| `--extra-experimental-features nix-command --extra-experimental-features flakes` | 7 |
| `--extra-experimental-features "nix-command flakes"` | 4 |
| `--extra-experimental-features nix-command` | 2 |

The spawn side drifted further. Four of the 11 spawns apply the CA-bundle env
that lets nix's libcurl trust the certificates rig already trusts. Seven do not,
and the seven are the runtime's two and the CLI's five. Some of those are
local-only (a store read, a hash of a local path) where the env changes nothing.
The rest fetch over the network: `rig publish` prefetches a locked
`git+https://` layer input, and `rig workspace update` and `rig add` refetch
flake inputs, all through spawns that leave `NIX_SSL_CERT_FILE` unset. On a host
whose nix has no cert file of its own (a nix-portable install, a container
without `ca-certificates`), those fetches fail. No bug report exists for this;
it is visible in the code, and it is the failure mode that gets misdiagnosed.

Publish is the worst of the seven because it swallows the error. The prefetch
runs through `.ok()?`, so a TLS failure becomes a layer rebuilt from card
metadata, or a complaint that the layer is not reconstructable. Neither message
mentions certificates, and the reconstructed path is refused for any layer with
packages, MCP servers, models, scripts, or triggers, which is most real layers.
The same file's direct `nix hash path` call skips the env too.

Cost: the next person to add a nix feature flag, or a new nix call, edits 13
literals and finds the missed one through a failure on a machine that is not
theirs. The count only grows, because a new call is written by copying the
nearest one.

## Solution

One module in rig-core owns how rig runs nix: the feature set it needs, the argv
prefix every command starts with, and the spawn that carries the TLS env. A call
site appends its subcommand and arguments, and nothing outside that module names
the feature flags. Adding a flag becomes one edit the compiler has to accept.
Publishing a layer over `git+https://` on a machine without a configured nix CA
bundle starts working, and the failures that remain name nix and its output.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: a mechanical move plus two decisions, with no state a user could ship in between, so one merge request carries the module and every call-site move.

## User stories

1. As a developer adding a nix feature flag or a new nix call, I want the flag
   list in one place, so I cannot miss a site and the missing site is not found
   by someone else's failed publish.
2. As someone running `rig publish` or `rig workspace update` on a host whose
   nix has no CA bundle, I want nix fetches to carry the certificates rig uses,
   so a remote layer fetch works or reports what actually failed.
3. As a reviewer, I want every nix argv built by a function a test can call, so
   a spelling change shows up in a diff instead of in a CI log.

## Implementation decisions

- rig-core owns it. The new module sits inside rig-core's existing nix
  integration and reuses its failure-detail rule, so one crate holds the argv
  prefix, the spawn, and the message. Both other crates already depend on
  rig-core: the CLI re-exports its `core` and `nix` modules, and the runtime
  calls into it for binary resolution.
- One spelling, two tokens:
  `--extra-experimental-features nix-command --extra-experimental-features flakes`.
  nix treats the one-token form the same, but two tokens keep the prefix a flat
  list of `&str` that splices into any argv and greps as one string. Four sites
  change bytes because of this: the runtime's store copy, the two `nix copy`
  calls, and the `--print-out-paths` build.
- The prefix is the default, not the only option. A call that needs less says so
  once, at the call, and the module doc records why. Two need less today, and
  both keep their current bytes: `path-info` against a local store root, and
  `hash path` on a local path. Both are local-only commands that have never
  needed flakes.
- Every spawn applies the TLS env. That is a change at seven sites. None of them
  can see the env today, and handing it to a local nix call changes nothing. The
  env has no opt-out: a caller that must run nix without it states the reason in
  the module doc, and none does today.
- The runner hands back the child's output. Callers keep their own message
  wording, their own label, and their own return types (stdout bytes, a value,
  or unit), because those strings are user-facing and already asserted. One
  wording change is deliberate: the publisher's runner reports the shared
  failure detail (stderr, then stdout, then `exit N`) where today it reports
  stderr alone. That only reaches users on a failing publish.
- Every argv becomes a pure builder a test can call without spawning a process,
  including the five sites that build argv inline next to their spawn today.
- Nix binary resolution stays as it is. The module takes the resolved path, it
  does not resolve one.

## Testing decisions

- The existing argv tests are both the safety net and the seam: argv in, exact
  bytes out, no process. Nine assertions across the three crates already work
  this way, and they are the reason this move is safe. Read them before moving
  anything: three of them assert argv that this spec changes on purpose, so they
  must be updated in the same change that changes the bytes, and a test that
  looks like it passed because it was edited to match a mistake is the real risk
  here.
- The five production sites that build argv inline at their spawn have no such
  test. Each gets one when it moves, written the way the existing ones are.
- The new module gets its own tests for the two things callers depend on: the
  default prefix is the documented bytes, and an opt-out produces the shorter
  argv.
- No test spawns nix. Composition is already proven by the flake checks; this
  change is about the command line rig hands to a binary that may not exist on
  the test machine.

## Out of scope

- No new nix capability, and no change to evaluation semantics.
- No wrapper around `nix build` beyond argv and spawn. Materialize logic stays
  where it is; this is not the place to move it.
- The release and CI shell scripts also spell the flag (four scripts). They are
  not rig invocations, the module cannot own them, and they stay.
- No folding of the runners' return types into one. Only the spawn, the prefix,
  and the failure detail are shared.
- No capability probe or version check for the flags. rig keeps assuming a nix
  that has them.

## Further notes

- Prior art, same tree: the failure-detail rule used to be five copies of one
  sentence and became one module, argued the same way
  ([`process.rs`](../../../runtime-rs/crates/rig-core/src/nix/process.rs)). The
  shape of that change is worth checking against this one before the plan is
  written.
- Rejected: a proc macro or a builder type per subcommand. Thirteen call sites
  do not need a DSL, and a type hierarchy would add more surface than the six
  tokens it replaces.
- Ordering is a readability matter only. The four one-token sites change bytes,
  so converting them in one diff that does nothing else keeps their test updates
  next to the change they belong to.
- If there is a reason to leave the publisher's cert gap open, it did not turn
  up while reading the code. Say so before the plan; that site's acceptance
  changes with it.

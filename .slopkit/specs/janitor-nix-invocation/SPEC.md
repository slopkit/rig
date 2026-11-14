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

The code also sits in the wrong place. rig-core hosts the whole nix
integration: nine modules and about 2,700 lines, plus the 400-line system table
in `core`. rig-core calls nix itself from its registry, session, and card code,
so the dependency has to run that way, and every other crate reaches the module
through a one-line re-export the CLI keeps so its own imports can read
`crate::nix::…`. The result is that the layer which talks to an external program
is the hardest thing in the tree to depend on. runtime-core pulls all of rig-core
to resolve a nix binary. rig-core carries `rnix`, `rowan` and its own copy of the
eval schema whether the caller wanted them or not, and `rnix` in particular is
there for one 300-line source inspector.

Cost: the next person to add a nix feature flag, or a new nix call, edits 13
literals and finds the missed one through a failure on a machine that is not
theirs. The count only grows, because a new call is written by copying the
nearest one.

## Solution

A new crate, `rig-nix`, owns nix: how rig invokes it and everything shared about
it. Inside that crate one module owns the command line rig hands nix, so a call
site appends its subcommand and arguments and nothing else in the tree names the
feature flags. rig-core becomes a consumer of the crate instead of its host.

The visible outcomes: publishing a layer over `git+https://` on a machine
without a configured nix CA bundle works, a failure that remains names nix and
its output, and adding a flag or a nix call is one edit in one crate the
compiler has to accept.

## Delivery shape

- Size: medium
- Shape: epic+tasks
- Rationale: the move is large but mechanical and changes no behaviour; the consolidation is small and does. Separate merge requests keep the move reviewable as a move.

## User stories

1. As a developer adding a nix feature flag or a new nix call, I want the flag
   list in one place, so I cannot miss a site and the missing site is not found
   by someone else's failed publish.
2. As someone running `rig publish` or `rig workspace update` on a host whose
   nix has no CA bundle, I want nix fetches to carry the certificates rig uses,
   so a remote layer fetch works or reports what actually failed.
3. As a reviewer, I want every nix argv built by a function a test can call, so
   a spelling change shows up in a diff instead of in a CI log.
4. As a maintainer changing something that concerns only nix, I want it in a
   crate whose dependencies I can list, so I do not have to reason about rig-core
   to change how a subprocess is spawned.

## Implementation decisions

- A new crate `rig-nix` in the Rust workspace, beside the other crates, listed
  as a workspace member and added to the CLI's path dependencies. rig-core
  depends on it; the CLI and the runtime may depend on it directly.
- The direction is one-way and it is the whole reason for the crate. `rig-nix`
  depends on std, serde, regex, and the two parsing crates the source inspector
  already uses. It does not depend on rig-core. rig-core, the runtime crate, and the CLI
  depend on `rig-nix`, because rig-core's registry, session, and card code call
  nix and a crate above rig-core could not be reached from them.
- What moves into it: nix binary resolution, the system table, the failure
  detail rule, prefetch argv and its JSON, narinfo, the cache copy, the build and
  materialize invocation with the output it reads, the eval call with the schema
  types it deserializes, the nix source inspector, and the nix half of the TLS
  helper (the CA bundle and the env that points nix at it).
- What stays above: rig's own model and state. The rustls client config used for
  HTTP, the error type, path and config resolution, and the OCI card format. The
  crate takes the cache directory as an argument rather than reading rig's
  config, and takes the image kind as the plain string the caller already has
  rather than rig's enum. rig-core owns the single conversion from the crate's
  error type, and from its flake output kind, into rig's own.
- The PEM collection moves down with the bundle, so it exists once; rig-core's
  rustls roots are built from the fragments the crate exposes.
- No compatibility shim. After the move rig-core has no nix module and the CLI
  has no nix re-export module; callers name the crate. Around 38 import lines
  change, which is mechanical.
- Inside the crate, one module owns the command line: one feature set, one argv
  prefix, and one spawn that applies the TLS env. A call site appends its
  subcommand and its arguments.
- The feature set is spelled with two tokens:
  `--extra-experimental-features nix-command --extra-experimental-features flakes`.
  nix treats the one-token form the same, but two tokens keep the prefix a flat
  list that splices into any argv and greps as one string. Four sites change
  bytes because of this: the runtime's store copy, the two `nix copy` calls, and
  the `--print-out-paths` build.
- The prefix is the default, not the only option. A call that needs less says so
  once, at the call, and the module doc records why. Two need less today and
  keep their current bytes: `path-info` against a local store root, and
  `hash path` on a local path. Both are local-only commands that have never
  needed flakes.
- Every spawn applies the TLS env. That is a change at seven sites. None of them
  can see the env today, and handing it to a local nix call changes nothing. The
  env has no opt-out: a caller that must run nix without it states the reason in
  the module doc, and none does today.
- Publisher failures stop being swallowed. A network fetch that fails returns
  its detail instead of turning into a rebuild from card metadata.
- The runner hands back the child's output. Callers keep their own label and
  return type (stdout bytes, a value, or unit). Wording may unify where two
  callers differ only in punctuation, and any message that changes keeps the
  operation it names. Failure text is allowed to change; nothing else is.
- Every argv becomes a pure builder a test can call without spawning a process,
  including the five sites that build argv inline next to their spawn today.
- Nix binary resolution stays as it is. The module takes the resolved path, it
  does not resolve one.

## Testing decisions

- Unit tests travel with the code they test. A test whose body changes during
  the move is a bug in the move, except where its import path changed, so the
  move diff should show renames rather than rewritten tests.
- The existing argv tests are both the safety net and the seam: argv in, exact
  bytes out, no process. Nine assertions across the three crates already work
  this way. Read them before moving anything: three of them assert argv that the
  consolidation changes on purpose, so they move in the change that changes the
  bytes, not before it. The real risk here is a test edited to match a mistake
  and then read as proof.
- The five production sites that build argv inline at their spawn have no such
  test. Each gets one when the consolidation reaches it, written the way the
  existing ones are.
- The command-line module gets tests for the two things callers depend on: the
  default prefix is the documented bytes, and an opt-out produces the shorter
  argv.
- The CLI's integration tests are the outside-in check on the move. They drive
  the binary, so any change they need means the move broke something.
- No test spawns nix. Composition is already proven by the flake checks; this
  work is about the command line rig hands to a binary that may not exist on the
  test machine.
- The new crate is a workspace member, so the existing clippy and test loop
  covers it without a new CI job.

## Out of scope

- Splitting rig-core's own primitives (its error type, path and config
  resolution) into a base crate so `rig-nix` could use them. That is a different
  change with a much wider diff; the parameter passing above is the cheap
  version.
- No new nix capability, and no change to evaluation semantics.
- No move of materialize logic. The crate calls `nix build` and reads what it
  produced; the merge rules stay where they are.
- The release and CI shell scripts also spell the flag (four scripts). They are
  not rig invocations, the crate cannot own them, and they stay.
- No capability probe or version check for the flags. rig keeps assuming a nix
  that has them.

## Further notes

- Prior art, same tree: the failure-detail rule used to be five copies of one
  sentence and became one module, argued the same way. That module moves as it
  is, and checking this plan's shape against that change is the cheapest review
  available.
- Rejected: a proc macro or a builder type per subcommand. Thirteen call sites
  do not need a DSL, and a type hierarchy would add more surface than the six
  tokens it replaces.
- Rejected: putting `rig-nix` above rig-core. rig-core's registry and session
  code call nix, so that direction is a dependency cycle, and pretending
  otherwise would mean moving registry code into the nix crate to break it.
- Rejected: keeping `rig_core::nix` as a re-export after the move. It would cost
  one line and keep every old import working, which is exactly why the old
  imports would never be fixed.
- The move must not edit the files it moves. Rename detection is what makes that
  merge request readable, and the consolidation is the next one.

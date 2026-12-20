---
mr_iid: 156
---
# Dead lambda bindings leave the Nix tree

## Problem statement

`.protector/expect.nix` waives 195 violations. The five that carry real weight,
the `gitlab-ci/*` pair and the dead import in the agent option schema, already
have an open task MR (!145), so today's guardian review leaves them alone.

What remains is dead lambda bindings. Two entries are `deadnix/unused-lambda-argument`:
one in the Chromium GStreamer overlay, one in the workspace loader. 106 more
are `deadnix/unused-lambda-pattern`, nearly every flake and Nix module in the
repo binding a name it never reads. The largest group is `outputs = { self, ... }`
in the layer and agent flakes, where `self` is never referenced, and module
headers like `{ lib, pkgs, ... }:` where one of the two is unused.

The cost is small but constant. Every reader of a flake or module header has to
check whether `self`, `lib` or `pkgs` is actually in play before removing or
adding something. Each entry also pins a content digest, so touching any of
these 106 files for an unrelated reason leaves a stale waiver behind.

## Solution

Every dead lambda binding in the 106 listed files and the two argument waivers
is deleted, and the 108 matching `.protector/expect.nix` lines go with it. The
eval, the generated agent images and the flake outputs stay byte-identical,
because dropping a lambda binding that is never read changes nothing about what
the function accepts or returns.

## Delivery shape

- Size: small per file, 108 files total
- Shape: one task for the two `unused-lambda-argument` files, one task for the
  106-file `unused-lambda-pattern` sweep
- Rationale: the two argument fixes and the sweep are independent and share no
  file except `modules/agent/workspace.nix`, which carries one entry of each
  kind. Each task deletes the expect entries for the files it touches.

## User stories

1. As a reader of a flake or module header, I want every name in the pattern to
   be one the body reads, so I do not have to check whether `self` or `lib` is
   real before editing.
2. As a maintainer, I want the 108 dead-binding waivers gone, so the gate
   reports a new unused lambda the day someone adds one.
3. As a reviewer, I want each edit to remove only an unread pattern binding,
   so I can check a diff without running the evaluation.

## Implementation decisions

### Item 1: `deadnix/unused-lambda-argument` on `layers/chromium/slim-gst-overlay.nix`

- Expect entry: `.protector/expect.nix` line 3, policy
  `deadnix/unused-lambda-argument`, subject
  `layers/chromium/slim-gst-overlay.nix`, digest
  `b2d066303375417a9013fde0e376f76a92297e0415f86070c95f6a6e66d9e6c9`.
- Guessed consequence: minor. `overrideScope (_gfinal: gprev: { ... })` discards
  the first scope argument `gfinal`. The underscore prefix says the author knew
  it was unused, and deadnix reports it anyway. No behaviour depends on it.
- Proposed refactor: in `layers/chromium/slim-gst-overlay.nix`, change
  `_gfinal` to `_` in the `overrideScope` lambda. Leave `gprev` and the body
  untouched.
- Acceptance test: the expect entry at line 3 is deleted; deadnix reports no
  `unused-lambda-argument` for the file; `nix flake check` and
  `bun run test:nix` give the same result.

### Item 2: `deadnix/unused-lambda-argument` on `modules/agent/workspace.nix`

- Expect entry: `.protector/expect.nix` line 4, policy
  `deadnix/unused-lambda-argument`, subject `modules/agent/workspace.nix`,
  digest `6533190a8ff315b31374c31b70a0fa45a08fbd4bc23b084f17b85487f2f1e97f`.
- Guessed consequence: minor. The module header `{ lib, pkgs, ... }:` binds
  `pkgs`, but the file only calls `lib` and the separate `nixpkgs` argument of
  the workspace function. `rig.lib.workspace` is imported by every workspace
  flake, so the dead name is copied into every consumer's mental model of the
  module signature.
- Proposed refactor: in `modules/agent/workspace.nix`, change the header to
  `{ lib, ... }:` and leave the body as it is.
- Acceptance test: the expect entry at line 4 is deleted; deadnix reports no
  `unused-lambda-argument` for the file; the workspace flake evaluates to the
  same outputs.

### Item 3: the 106 `deadnix/unused-lambda-pattern` entries

- Expect entries: `.protector/expect.nix` lines 5 to 110, policy
  `deadnix/unused-lambda-pattern`. The range covers the root flake, every agent
  and layer flake and `default.nix`, the `modules/agent` and `modules/harness`
  files, and the `modules/agent/tests` fixtures.
- Guessed consequence: minor. Examples: `outputs = { self, ... }:` in a flake
  whose `self` is never referenced; `{ lib, pkgs, ... }:` in a layer module
  that reads only `pkgs`; the `name` binding in the `catalogAgents` `mapAttrs`
  in `modules/agent/workspace.nix`, which never reads it. None changes
  behaviour; together they add 106 stale digests to the waiver file.
- Proposed refactor: in each of the 106 files, delete from the lambda pattern
  only the binding deadnix names. Where it was the only binding, the pattern
  becomes `{ ... }:`; do not drop `...` and do not replace the pattern with
  `_`. Leave every expression, default, and comment as it is. The two entries
  that share `modules/agent/workspace.nix` with item 2 are separate lines at
  lines 5 to 110; the task for this item removes the pattern entry, and item 2's
  task removes the argument entry.
- Acceptance test: all 106 expect entries at lines 5 to 110 are deleted, not
  re-pinned; `protector check --dir . --gate ci` reports no
  `deadnix/unused-lambda-pattern` finding; `nix flake check`,
  `bun run test:nix` and the existing Rust and Bun tests are unchanged.

### Verification for all three

The proof is the gate. `protector check --dir . --gate ci` (or the MR's
`protector check` job) must report no unexpected violation, and every deleted
line must be gone from `.protector/expect.nix`. Deleting an entry without fixing
the finding, or re-pinning a digest to new content, is not a fix.

## Testing decisions

- The protector gate is the seam that proves each waiver can go: the finding
  disappears with the entry deleted and no new one appears.
- The Nix edits are covered by the existing flake checks (`bun run test:nix`)
  and the workspace evaluation. Removing an unread binding changes no output,
  so no new test is needed; the existing checks failing to change is the
  signal.
- The Chromium overlay edit is evaluated as part of the chromium layer, so any
  change to its override shape shows in flake evaluation.

## Out of scope

- The 84 `nixfmt/nixfmt` entries. Formatting is its own mechanical sweep and
  next in line.
- The five entries already carried by open MR !145 (the two `gitlab-ci/*`
  entries, `deadnix/unused-let-binding` in `modules/agent/options.nix`, and the
  two unused Cargo crates). Do not touch them here.
- Any protector layout change. `.protector/stack.nix`, `.protector/flake.nix`
  and `.protector/flake.lock` are current and untouched.
- Any change to evaluated outputs, generated agent files, or CI behaviour.

## Further notes

- The protector binary in this checkout reports `0.1.0` and rejects
  `.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`. That
  field is valid and newer than the local binary; do not remove it. The layout
  was checked by hand: no legacy root `protector.stack.nix` or
  `protector.expect.nix` exists, `.protector/stack.nix` is present, and every
  `rev` it pins appears in both `.protector/flake.nix` and
  `.protector/flake.lock`.
- Rejected: converting any of these waivers into a `# nix deadnix: ignore`
  comment. That hides the finding the same way the expect entry does.

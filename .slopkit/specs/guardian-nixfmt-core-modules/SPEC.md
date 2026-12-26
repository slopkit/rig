---
mr_iid: 219
---
# Format the five core composition Nix files and delete their nixfmt waivers

## Problem statement

`.protector/expect.nix` holds 61 waivers on current main, every one
`nixfmt/nixfmt`. The layout is current: `.protector/stack.nix` and
`.protector/expect.nix` sit in `.protector/`, no legacy root file remains, and
every `rev` pinned in `stack.nix` appears in `.protector/flake.nix` and
`.protector/flake.lock`. The local `protector` binary reports itself as `0.1.0`
and rejects `.protector/stack.nix` with `Unknown field
backends.gitlab-ci.dependsOn`, so `protector sync --check` cannot run here; the
pins were compared by hand and match. The MR pipeline's `protector:check` job
is the authority for the gate.

All 61 waivers are formatting. Five name the files that compose the engine and
load the workspace: the root `flake.nix`, `modules/agent/flake.nix`,
`modules/agent/layer.nix`, `modules/agent/lib.nix` and
`modules/agent/workspace.nix`. They carry the public flake outputs, the module
option schema, the composition algorithm and the workspace loader, so they are
the files most often edited when adding a layer or an agent.

What the pinned nixfmt would change is visible in each file. The root
`flake.nix` line 238 reads `bundled-worktrunk-layer =pkgs.runCommand` with no
space after `=`. `modules/agent/layer.nix` indents option bodies four spaces.
`modules/agent/workspace.nix` puts two module headers on lines 1 and 2 and uses
inline `then { imports = ... }`. `modules/agent/lib.nix` keeps old-style
`if ... then ... else` wrapping and `{ inherit visiting done out; }` spacing.
`modules/agent/flake.nix` wraps lambda patterns with leading commas and
four-space indentation.

Each waiver pins a SHA-256 digest of the file content. Any unrelated edit to
one of these five files stales its waiver and forces a re-pin or deletion, so
the formatter stays unenforceable on the files a reviewer opens most when
changing composition.

## Solution

The five files are formatted with the nixfmt the protector nixfmt adapter
runs, and their five `nixfmt/nixfmt` entries are deleted from
`.protector/expect.nix`. The files evaluate and build to the same outputs as
before, because nixfmt changes whitespace, line breaks and comma placement
only. With the waivers gone, a formatting regression in these five files fails
the protector gate instead of being suppressed.

## Delivery shape

- Size: small, 5 files formatted and 5 expect lines deleted
- Shape: one task
- Rationale: one mechanical formatter run plus one deletion pass over five
  entries of a single policy; splitting per file costs more review loops than
  it saves.

## User stories

1. As a reviewer of the composition engine, I want each of these five Nix files
   already in the shape the pinned nixfmt produces, so a formatting diff never
   mixes with a behavior change.
2. As the guardian, I want these five `nixfmt/nixfmt` entries deleted, so the
   gate reports a formatting regression in these files instead of hiding it.
3. As a maintainer, I want the remaining 56 `nixfmt/nixfmt` waivers left
   untouched, so this review stays a small, reviewable diff.

## Implementation decisions

### Item 1: root flake

- Expect entry: policy `nixfmt/nixfmt`, subject `flake.nix`, line 23, digest
  `60c80c6b780d60b4ffd6036c70567a51d73fdff6ce7c17e2d0fc19db07ba2cd0`.
- Guessed consequence: minor. Formatting only, and nixfmt cannot change Nix
  evaluation. The cost is a digest that goes stale on any unrelated edit to the
  root flake and a reviewer who cannot run the formatter on the entry point.
- Proposed refactor, exact files: format `flake.nix` in place with the
  adapter's nixfmt and delete line 23 from `.protector/expect.nix`.

### Item 2: agent engine flake

- Expect entry: policy `nixfmt/nixfmt`, subject `modules/agent/flake.nix`,
  line 57, digest
  `2a6dc7a85e3fba7f2ee113e4740d45d9031a1cb82e4a385c4f1f2e72e23243c6`.
- Guessed consequence: minor. Formatting only. The cost is a stale digest on a
  file that defines the engine's outputs and is edited whenever the engine
  gains an output.
- Proposed refactor, exact files: format `modules/agent/flake.nix` in place with
  the adapter's nixfmt and delete line 57 from `.protector/expect.nix`.

### Item 3: layer module schema

- Expect entry: policy `nixfmt/nixfmt`, subject `modules/agent/layer.nix`,
  line 58, digest
  `62e1f1b54bb86d698b37941156ea9a69d45d0742db2fcead5e5a08c83f0bbdaf`.
- Guessed consequence: minor. Formatting only. The cost is a stale digest on the
  module schema every layer is checked against, and inconsistent indentation
  against the formatted layer files.
- Proposed refactor, exact files: format `modules/agent/layer.nix` in place with
  the adapter's nixfmt and delete line 58 from `.protector/expect.nix`.

### Item 4: engine library

- Expect entry: policy `nixfmt/nixfmt`, subject `modules/agent/lib.nix`, line
  59, digest
  `1a0974678ed08a94b854742080043bee3cb55f04554ae722a1b743341bd58304`.
- Guessed consequence: minor. Formatting only. The cost is a stale digest on the
  composition algorithm and inconsistent condition wrapping against the rest of
  the formatted engine.
- Proposed refactor, exact files: format `modules/agent/lib.nix` in place with
  the adapter's nixfmt and delete line 59 from `.protector/expect.nix`.

### Item 5: workspace loader

- Expect entry: policy `nixfmt/nixfmt`, subject `modules/agent/workspace.nix`,
  line 61, digest
  `1c7805cb67fa601eca04185d46151791e396f1e36931346502f6b1f028d58ce7`.
- Guessed consequence: minor. Formatting only. The cost is a stale digest on the
  module that loads every layer and agent declaration, and two stacked module
  headers that read as if the first line were a file comment.
- Proposed refactor, exact files: format `modules/agent/workspace.nix` in place
  with the adapter's nixfmt and delete line 61 from `.protector/expect.nix`.

### Acceptance test

The five entries in the table above are gone from `.protector/expect.nix`;
`protector check --dir . --gate ci` (or the MR's `protector:check` job) reports
no `nixfmt/nixfmt` finding for these five files and no unexpected violation of
any other policy; each of the five files passes `nixfmt --check` with the
adapter's binary; `nix flake check` and `bun run test:nix` give the same result
as on main; the diff of each file is whitespace, line-break and comma placement
only, with no expression, default, string or comment text changed. User-visible
behavior is unchanged.

## Testing decisions

- The protector gate proves the five entries can go and that no other policy's
  waiver went stale. Nothing else can prove an expect entry was earned.
- The Nix side is covered by the existing flake checks (`bun run test:nix`) and
  the workspace evaluation. Formatting changes no evaluated value, so no new
  test is needed; comparing the flake checks with main before and after is the
  check.
- The formatter is observed through `nixfmt --check` on the five files with the
  adapter's binary, so a hand-edited file cannot pass as formatted.

## Out of scope

- The other 56 `nixfmt/nixfmt` waivers. Formatting them here would mix a sweep
  into this review; later guardian reviews take them in small groups.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or
  `.protector/flake.lock`.
- Re-pinning a digest instead of deleting the entry.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behavior change to the flake outputs, module schema, composition algorithm
  or workspace evaluation.

## Further notes

- The protector binary in this checkout reports `0.1.0` and rejects
  `.protector/stack.nix` with `Unknown field
  backends.gitlab-ci.dependsOn`. That field is legitimate and newer than the
  local binary; do not remove it from the stack. The MR pipeline's
  `protector:check` job is the authority for the gate.
- The formatter binary is the `nixfmt` the protector nixfmt adapter runs, from
  the protector execution shell's pinned nixpkgs, not a PATH binary. A different
  nixfmt release can lay a file out differently and pass a local check while
  the gate still reports it. If that binary cannot be reached where the task
  runs, stop and report the command tried rather than hand-formatting or editing
  the expect file without its output.

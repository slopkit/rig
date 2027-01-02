---
mr_iid: 312
---
# Format the secret, harness and base Nix files and delete their nixfmt waivers

## Problem statement

`.protector/expect.nix` holds 55 waivers on current main, every one
`nixfmt/nixfmt`. The layout is current: `.protector/stack.nix` and
`.protector/expect.nix` sit in `.protector/`, no legacy root file remains, and
every `rev` pinned in `stack.nix` appears in `.protector/flake.nix` and
`.protector/flake.lock`. The local `protector` binary reports itself as `0.1.0`
and rejects `.protector/stack.nix` with `Unknown field
backends.gitlab-ci.dependsOn`, so `protector sync --check` cannot run here; the
pins were compared by hand and match. The MR pipeline's `protector:check` job
is the authority for the gate.

All 55 waivers are formatting. Five name the files that guard secrets, shape
harness settings and hooks, or underpin every agent:

- `layers/secret-guard/default.nix` sets the `privileged` harness list, ships
  the LD_PRELOAD package that swaps fake secret values at exec, and merges an
  AGENTS.md. Its body is indented four spaces and opens with an empty line.
- `layers/secret-tools/default.nix` declares the `SOPS_AGE_KEY` and
  `SOPS_AGE_KEY_FILE` secrets and the sops, age and vals packages. Its body is
  indented four spaces.
- `modules/harness/claude.nix` turns portable hooks into the
  `.claude/settings.json` commands Claude Code runs. Its `lib.foldl'` lambda
  and nested attribute sets use four-space continuation indentation.
- `modules/harness/flue.nix` writes `harness.json`, derives `privileged` from
  the secret-guard list, and forwards portable hooks to the warm service. Its
  wrapped lambda and `builtins.toJSON` expression use old-style line breaks.
- `layers/base/default.nix` is the base layer every agent composes: shared
  runtime conventions, the busybox `vi` shim and the `agentfile-base` skill.
  Its body is indented four spaces.

Each waiver pins a SHA-256 digest of the file content. Any unrelated edit to
one of these five files stales its waiver and forces a re-pin or deletion, so
the formatter stays unenforceable on security- and harness-facing files and a
future formatting change can hide behind the waiver.

## Solution

The five files are formatted with the nixfmt the protector nixfmt adapter
runs, and their five `nixfmt/nixfmt` entries are deleted from
`.protector/expect.nix`. The files evaluate and build to the same outputs as
before, because nixfmt changes whitespace and layout only. With the waivers
gone, a formatting regression in these five files fails the protector gate
instead of being suppressed.

## Delivery shape

- Size: small, 5 files formatted and 5 expect lines deleted
- Shape: one task
- Rationale: one mechanical formatter run plus one deletion pass over a single
  policy's entries; splitting per file costs more review loops than it saves.

## User stories

1. As a reviewer of a security- or harness-facing Nix file, I want the file
   already in the shape the pinned nixfmt produces, so a formatting diff never
   mixes with a behavior change.
2. As the guardian, I want these five `nixfmt/nixfmt` entries deleted, so the
   gate reports a formatting regression in these files instead of hiding it.
3. As a maintainer, I want the remaining 50 `nixfmt/nixfmt` waivers left
   untouched, so this review stays a small, reviewable diff.

## Implementation decisions

### Item 1: secret-guard layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/secret-guard/default.nix`,
  line 47, digest
  `a67df24b0659fb4cbcf2a83f20810f54e108198b3674be7b4d2a9b26d526c8d8`.
- Guessed consequence: minor. Formatting only, and nixfmt cannot change Nix
  evaluation. The file is ranked first because it defines the privileged
  harness list and the LD_PRELOAD secret swap; a stale digest on any edit to it
  makes the formatter unenforceable on the secret guard.
- Proposed refactor, exact files: format `layers/secret-guard/default.nix` in
  place with the adapter's nixfmt and delete line 47 from
  `.protector/expect.nix`.

### Item 2: secret-tools layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/secret-tools/default.nix`,
  line 48, digest
  `6f60247011e2c832ba702570212da123e66d73ab52ad694ef93a37e0f846044b`.
- Guessed consequence: minor. Formatting only. The file declares the sops and
  age secret lines, so a formatting waiver there hides formatter drift in the
  layer that names where secret keys come from.
- Proposed refactor, exact files: format `layers/secret-tools/default.nix` in
  place with the adapter's nixfmt and delete line 48 from
  `.protector/expect.nix`.

### Item 3: Claude Code harness module

- Expect entry: policy `nixfmt/nixfmt`, subject `modules/harness/claude.nix`,
  line 56, digest
  `02e88c16e6cf197b483b169b2c8475da3a3a1650a297a86f8d76025d08a212c1`.
- Guessed consequence: minor. Formatting only. The module emits hook commands
  that Claude Code executes, so a waiver that staleness blocks the formatter
  on this file undermines the formatting baseline of executed configuration.
- Proposed refactor, exact files: format `modules/harness/claude.nix` in place
  with the adapter's nixfmt and delete line 56 from `.protector/expect.nix`.

### Item 4: Flue harness module

- Expect entry: policy `nixfmt/nixfmt`, subject `modules/harness/flue.nix`,
  line 57, digest
  `8514676df126c124298f87448351d2ef11a519c6bb613b6e931919c131a0c0f3`.
- Guessed consequence: minor. Formatting only. The module derives the service
  `privileged` flag from the secret-guard list and forwards hooks, so it sits
  next to the security guard and is edited whenever the service contract
  moves.
- Proposed refactor, exact files: format `modules/harness/flue.nix` in place
  with the adapter's nixfmt and delete line 57 from `.protector/expect.nix`.

### Item 5: base layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/base/default.nix`,
  line 24, digest
  `c552eef06aa001b9fa1508d2eed4c9edb2b4fe43896831b018c08ecd05f5eb50`.
- Guessed consequence: minor. Formatting only. Every agent composes the base
  layer, so its layout sets the example for the other layer files and its
  digest goes stale on the most common kind of layer edit.
- Proposed refactor, exact files: format `layers/base/default.nix` in place
  with the adapter's nixfmt and delete line 24 from `.protector/expect.nix`.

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

- The other 50 `nixfmt/nixfmt` waivers. Formatting them here would mix a sweep
  into this review; later guardian reviews take them in small groups.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or
  `.protector/flake.lock`.
- Re-pinning a digest instead of deleting the entry.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behavior change to the secret guard, the secret tools layer, the harness
  modules or the base layer.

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
- Rejected: refreshing the five digests in place. That keeps the waivers and
  silences the findings, which is what the guardian review exists to remove.

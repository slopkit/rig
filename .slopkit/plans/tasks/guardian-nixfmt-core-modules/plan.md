---
title: Format the five core composition Nix files and delete their nixfmt waivers
status: "status::draft"
kind: task
source_mr_iid: 219
split_from_mr_iid: 219
mr_iid: 221
---
# The five core composition Nix files are formatted and their protector waivers are gone

**Outcome:** the five Nix files that compose the engine and load the workspace (the root flake, the agent engine flake, the layer module schema, the engine library and the workspace loader) are in the layout the protector's nixfmt produces, and their five `nixfmt/nixfmt` entries are deleted from `.protector/expect.nix`, so the protector gate reports a future formatting regression in these files instead of waiving it.
**Spec:** [.slopkit/specs/guardian-nixfmt-core-modules/SPEC.md](../../specs/guardian-nixfmt-core-modules/SPEC.md), items 1–5.

## Problem and evidence

`.protector/expect.nix` waives formatting on the five files a reviewer opens most when changing composition: the root `flake.nix` carries the public outputs, `modules/agent/flake.nix` the engine outputs, `modules/agent/layer.nix` the option schema, `modules/agent/lib.nix` the composition algorithm and `modules/agent/workspace.nix` the workspace loader. Each waiver pins a content digest, so any unrelated edit to one of them stales its waiver and forces a re-pin or deletion.

What the pinned nixfmt would change is visible in each: the root flake runs `=pkgs.runCommand` with no space after `=`, the layer schema indents option bodies four spaces, the workspace loader stacks two module headers and inlines a `then { imports = ... }`, the engine library keeps old `if ... then ... else` wrapping, and the engine flake wraps lambda patterns with leading commas.

## In scope

- Format exactly the five subjects named in the spec's items 1–5, in place, with the nixfmt binary the protector nixfmt adapter runs, and commit its output unchanged.
- Delete the five matching `nixfmt/nixfmt` entries from `.protector/expect.nix`; no re-pinning and no new entries.

## Out of scope

- The other 56 `nixfmt/nixfmt` waivers, and formatting any file outside these five.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behaviour change to flake outputs, the module schema, the composition algorithm or workspace evaluation.

## Risks and unknowns

- **Wrong formatter binary.** The adapter resolves `nixfmt` from the protector execution shell's pinned nixpkgs, not from PATH; another release can lay a file out differently and pass a local check while the gate still reports it. Check: `nixfmt --check` with that shell's binary and the MR's `protector:check` job. Fallback: if the binary cannot be reached where the task runs, stop and report the command tried rather than hand-formatting or editing the expect file without its output.
- **Local gate unavailable.** The local protector binary rejects `.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`; the MR pipeline's `protector:check` job is the authority. Check: the job log shows the five findings gone and no new finding. Fallback: if an unrelated finding appears, stop and report it; do not re-pin or edit another policy's entry.
- **Collateral stale waiver.** Formatting a subject stales another policy's digest on the same file if one existed. Verified today: each of the five carries only its `nixfmt/nixfmt` entry. Check: the same gate run reports no unexpected finding. Fallback: revert that file and report it.
- **Formatter changes more than layout.** nixfmt reflows whitespace, line breaks and commas only. Check: ignoring whitespace and commas, each file is identical to main. Fallback: if any token differs, revert and report rather than commit it.

## Dependencies

None. The other 56 nixfmt waivers are later guardian reviews and do not overlap these five subjects.

## Approach

Run the adapter's nixfmt — the binary from the protector shell's pinned nixpkgs, not a PATH binary — over exactly the five subjects, commit its output with no hand edits, then delete the five entries from `.protector/expect.nix` matching by policy and subject and confirming each digest equals the spec's, so a drifted expect file is noticed rather than silently half-edited. Formatting changes layout only, so evaluated outputs stay the same.

Rejected: re-pinning the five digests in place, which keeps the waivers and silences the findings. Rejected: formatting the remaining 56 waivers in the same pass, which turns a five-file review into a sweep.

## Acceptance criteria

- Given the five subjects from the spec's items 1–5, the protector gate with its pinned nixfmt adapter reports no `nixfmt/nixfmt` finding for any of them, and no unexpected finding under any other policy.
- `.protector/expect.nix` holds no `nixfmt/nixfmt` entry for those five subjects; every other entry — the remaining 56 `nixfmt/nixfmt` waivers and all other policies — is unchanged byte for byte.
- Each of the five files is already in the pinned nixfmt's layout: running that formatter on it again produces no change.
- For each of the five files, ignoring whitespace, line breaks and commas, the content is identical to main — no expression, default, string or comment text changed.
- Composition and workspace evaluation give the same results as on main: the flake checks pass as before and a sample workspace evaluates to the same catalog.
- No Nix file outside the five subjects is modified by the formatter, and `.protector/stack.nix`, `.protector/flake.nix` and `.protector/flake.lock` are untouched.

## Proof

- **Gate:** the MR's `protector:check` job log shows the five `nixfmt/nixfmt` findings gone and no new finding; the local protector binary cannot evaluate `.protector/stack.nix`, so the job is the evidence.
- **Formatter:** `nixfmt --check` run with the adapter's binary over the five files — record the command, binary source and exit status 0.
- **Layout-only:** a diff of each file against main after stripping whitespace and commas is empty — record the command.
- **Expect file:** the `.protector/expect.nix` diff shows exactly the five deletions and no other line changed.
- **Composition:** `bun run test:nix` before and after — same checks pass, same output paths.
- **Scope:** the MR diff lists only the five subjects and `.protector/expect.nix`.

## Open decisions

None.

---
title: Format the five core composition Nix files and delete their nixfmt waivers
status: "status::draft"
kind: task
source_mr_iid: 219
split_from_mr_iid: 219
mr_iid: 221
---
# The five core composition Nix files are formatted and their nixfmt waivers are gone

**Outcome:** the five Nix files that compose the engine and load the workspace are in the layout the protector's pinned nixfmt produces, and their five `nixfmt/nixfmt` waivers are gone from `.protector/expect.nix`, so the protector gate reports a future formatting regression in these files instead of waiving it.
**Spec:** [.slopkit/specs/guardian-nixfmt-core-modules/SPEC.md](../../specs/guardian-nixfmt-core-modules/SPEC.md), items 1 through 5.

## Problem and evidence

`.protector/expect.nix` holds 61 `nixfmt/nixfmt` waivers on main. Five name the files a reviewer opens most when changing composition: the root `flake.nix`, `modules/agent/flake.nix`, `modules/agent/layer.nix`, `modules/agent/lib.nix` and `modules/agent/workspace.nix`. Each waiver pins a digest of the file's content, so any unrelated edit to one of them stales its waiver and forces a re-pin or deletion.

The differences the pinned nixfmt would close are visible in each file. The root flake line 238 reads `bundled-worktrunk-layer =pkgs.runCommand` with no space after `=`. `modules/agent/layer.nix` indents option bodies four spaces. `modules/agent/workspace.nix` stacks two module headers on its first two lines and inlines a `then { imports = ... }`. `modules/agent/lib.nix` uses old-style `if ... then ... else` wrapping. `modules/agent/flake.nix` wraps lambda patterns with leading commas.

## In scope

- Format exactly the five subjects named in the spec's items 1 through 5, in place, with the nixfmt the protector execution shell carries, and commit that output without hand edits.
- Delete the five matching `nixfmt/nixfmt` entries from `.protector/expect.nix`, matched by policy and subject after confirming each digest still equals the digest in the spec. No re-pinning and no new entries.

## Out of scope

- The other 56 `nixfmt/nixfmt` waivers, and formatting any file outside these five.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behaviour change to flake outputs, the module schema, the composition algorithm or workspace evaluation.

## Risks and unknowns

- **Wrong formatter binary.** The adapter runs the `nixfmt` the protector execution shell provides, which `.protector/flake.nix` takes from its pinned nixpkgs and `.protector/flake.lock` locks. A different nixfmt on PATH can lay a file out differently, pass a local check, and still leave the gate reporting it. Check: run `nixfmt --check` on the five files from inside that execution shell, and read the MR's `protector:check` job. Fallback: if the shell or its nixfmt cannot be built where the task runs, stop and report the command tried instead of hand-formatting or editing the expect file without its output.
- **Local gate unavailable.** The local `protector` binary (0.1.0) rejects `.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`, so the gate cannot run locally. The MR pipeline's `protector:check` job is the authority. Check: its log shows the five findings gone and no new finding. Fallback: if an unrelated finding appears, stop and report it; do not re-pin or edit another policy's entry.
- **Collateral stale waiver or drifted digest.** Each of the five subjects currently carries only its `nixfmt/nixfmt` waiver, but another waiver or a content edit can land before implementation. Check: before deleting, confirm each subject still has exactly one waiver, that its digest matches the spec, and that the same gate run reports no unexpected finding. Fallback: stop and report the drifted or extra entry rather than guess, and revert a file if formatting it staled another policy's waiver.
- **Formatter changes more than layout.** nixfmt reflows whitespace, line breaks and commas, and in some contexts adds parentheses to keep grouping. Check: ignoring whitespace, line breaks, commas and any added grouping parentheses, each file is identical to main. Fallback: if any expression, default, string or comment text differs, revert and report rather than commit it.

## Dependencies

None. The other 56 nixfmt waivers are later guardian reviews and do not overlap these five subjects.

## Approach

Use the execution shell's nixfmt, not an arbitrary PATH binary, over exactly the five subjects, and keep its output unchanged. Then delete the five expect entries by policy and subject, checking each digest against the spec before removing it so a drifted file is noticed rather than silently half-edited. Formatting changes layout only, so evaluated outputs stay the same; no expression is rewritten to satisfy the formatter.

Rejected: re-pinning the five digests in place, which keeps the waivers and leaves the findings suppressed. Rejected: formatting the remaining 56 waived files in the same pass, which turns a five-file review into a sweep.

## Acceptance criteria

- Given this change on main, when the protector gate runs, then it reports no `nixfmt/nixfmt` finding for the five subjects and no finding under any other policy changed.
- `.protector/expect.nix` contains no `nixfmt/nixfmt` entry for the five subjects; every other entry, including the remaining 56 nixfmt waivers and all other policies, is unchanged byte for byte.
- Given the execution shell's nixfmt, when it runs over each of the five files, then it produces no change; none of the five was hand-edited into a layout the formatter would rewrite.
- For each of the five files, ignoring whitespace, line breaks, commas and any grouping parentheses the formatter adds, the content is identical to main, so no expression, default, string or comment changed.
- Composition and workspace evaluation give the same results as on main: the checks that pass on main pass here, including the catalog assertions they make.
- No Nix file outside the five subjects is modified, and `.protector/stack.nix`, `.protector/flake.nix` and `.protector/flake.lock` are untouched.

## Proof

- **Gate:** the MR's `protector:check` job log shows the five `nixfmt/nixfmt` findings gone and no new finding. The local protector binary cannot evaluate `.protector/stack.nix`, so the job is the evidence.
- **Formatter:** `nixfmt --check` run from the protector execution shell over the five files; record the command that entered the shell, the binary's path or version, and exit status 0.
- **Layout-only:** for each of the five files, a diff against main after stripping whitespace and commas is empty; record the command. If the formatter adds a parenthesis, show it only groups the expression that was already there.
- **Expect file:** the `.protector/expect.nix` diff shows exactly the five entry deletions and no other line changed.
- **Composition:** `bun run test:nix` on main and on this branch; record the check names and that all pass on both.
- **Scope:** the implementation diff against the plan commit lists only the five subjects and `.protector/expect.nix`.

## Open decisions

None.

---
title: Format the 20 Nix files whose only waiver is nixfmt
status: "status::draft"
kind: task
spec: guardian-nixfmt-only-files
source_mr_iid: 168
split_from_mr_iid: 168
mr_iid: 169
---
# The 20 nixfmt-only Nix files are formatted and their protector waivers are gone

**Outcome:** the 20 Nix files whose only waiver is `nixfmt/nixfmt` are formatted with the protector's nixfmt, and their 20 entries are deleted from `.protector/expect.nix`, so the protector gate reports a future formatting regression in those files instead of waiving it.
**Spec:** [.slopkit/specs/guardian-nixfmt-only-files/SPEC.md](../../specs/guardian-nixfmt-only-files/SPEC.md), item 1.

## Problem and evidence

`.protector/expect.nix` holds 20 `nixfmt/nixfmt` entries for files that carry no other waiver, each pinning a content digest. Any unrelated edit to one of these files stales its waiver and forces a re-pin or deletion, and a reviewer cannot run the pinned formatter on the tree without producing a diff in files the gate suppresses. Examples: the classic leading-comma lambda patterns in `layers/claude-code/default.nix` and `modules/harness/default.nix`, and the older formatting in `devenv.nix` and `deploy.nix`.

## In scope

- Run the nixfmt binary the protector nixfmt adapter runs over exactly the 20 files listed in the spec's Item 1 table, in place, and commit its output unchanged.
- Delete the 20 matching `nixfmt/nixfmt` entries from `.protector/expect.nix`; no re-pinning, no new entries.

## Out of scope

- The other 63 `nixfmt/nixfmt` waivers (files that also carry a `deadnix` waiver; they wait for !157).
- The entries carried by !145, the 106 `deadnix/unused-lambda-*` entries, and formatting any file not in the table.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.

## Risks and unknowns

The local protector binary rejects `.protector/stack.nix` (`Unknown field backends.gitlab-ci.dependsOn`) and cannot run the full gate locally; the MR pipeline's `protector:check` job is the authority. If the pinned nixfmt binary is not reachable where the task runs, stop and report the command tried rather than hand-formatting or editing the expect file without its output. Editing the 20 files must not stale any other policy's waiver: the gate check on the MR exposes that.

## Dependencies

None.

## Approach

Run the protector adapter's nixfmt over exactly the 20 paths in the table (matching expect entries by policy and subject, not line number). Commit the formatter output with no hand edits, then delete the 20 entries from `.protector/expect.nix`. Formatting changes whitespace, line breaks and comma placement only, so the evaluated outputs stay the same.

## Acceptance criteria

- Given the 20 subjects in the spec table, the matching `nixfmt/nixfmt` entries are absent from `.protector/expect.nix`, and no other entry was added or re-pinned.
- The protector gate reports no `nixfmt/nixfmt` finding for these 20 files and no unexpected finding under any other policy.
- Each of the 20 files passes `nixfmt --check` with the adapter's binary.
- The diff of each Nix file contains only whitespace, line-break and comma placement changes; no expression, default, string or comment text changed, and no file outside the table was formatted.
- `nix flake check` and `bun run test:nix` give the same result as on main.

## Proof

- The MR's `protector:check` job log shows the 20 `nixfmt/nixfmt` findings gone with no new finding.
- `nixfmt --check` run with the adapter's binary on the 20 files exits 0.
- A whitespace-insensitive diff of each of the 20 files against main is empty.
- `bun run test:nix` output matches main.

## Open decisions

None.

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

`.protector/expect.nix` carries 192 waivers today: 83 `nixfmt/nixfmt`, 107 `deadnix/*` (106 `unused-lambda-*`, 1 `unused-let-binding`) and 2 `gitlab-ci/*`. 63 of the 83 nixfmt subjects also carry a deadnix waiver, and the remaining 20 carry no other waiver. Every waiver pins a SHA-256 digest of the file's content.

Those 20 are exactly the subjects in the spec's Item 1 table; checking the expect file confirms each is a `nixfmt/nixfmt` waiver whose subject has no other entry, with the digest the table lists. Examples of what the pinned formatter changes in them: the leading-comma lambda patterns in `layers/claude-code/default.nix` and `modules/harness/default.nix`, and the older layout in `devenv.nix` and `deploy.nix`.

The cost is a digest that goes stale on any unrelated edit to one of these files (forcing a re-pin or deletion), and a formatter a reviewer cannot run over the tree without producing diffs the gate suppresses.

## In scope

- Format exactly the 20 files in the spec's Item 1 table, in place, with the nixfmt binary the protector nixfmt adapter runs, and commit its output unchanged.
- Delete the 20 matching `nixfmt/nixfmt` entries from `.protector/expect.nix`; no re-pinning, no new entries.

## Out of scope

- The other 63 `nixfmt/nixfmt` waivers (files that also carry a `deadnix` waiver; they wait for !157).
- The entries carried by !145, the 106 `deadnix/unused-lambda-*` entries, and formatting any file not in the table.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.

## Risks and unknowns

- **Wrong formatter binary.** The adapter resolves `nixfmt` from the protector execution shell's own nixpkgs (the `nixpkgs` input in `.protector/flake.nix`, pinned to `cachix/devenv-nixpkgs` rev `958ba64a6f8820ccb96a433a2e28bfd5f5e91fd7` in `.protector/flake.lock`) — not from the root flake, not from whatever `nixfmt` is on the developer's PATH. A different nixfmt release can lay a file out differently and pass a local check while the gate still reports it. Check: `nixfmt --check` with that shell's binary, plus the MR's `protector:check` job. Fallback: if that binary cannot be reached where the task runs, stop and report the command tried rather than hand-formatting or editing the expect file without its output.
- **Local gate unavailable.** The local protector binary rejects `.protector/stack.nix` (`Unknown field backends.gitlab-ci.dependsOn`); the MR pipeline's `protector:check` job is the authority for the gate. Check: the job log shows the 20 findings gone and no new finding. Fallback: if the job reports an unrelated finding, stop and report it; do not re-pin or edit another policy's entry.
- **Collateral stale waiver.** Formatting one of the 20 would stale another policy's digest on the same subject if one existed. Verified today: none does. Check: the same gate run reports no unexpected finding. Fallback: revert that file's formatting and report it; do not touch the other waiver.
- **Formatter changes more than layout.** nixfmt reflows whitespace, line breaks and commas; it must not alter expression, default, string or comment text. Check: ignoring whitespace and commas, each file is byte-identical to main. Fallback: if any token differs, revert and report rather than commit it.

## Dependencies

None. The other 63 nixfmt waivers wait on !157 and the three non-nixfmt entries on !145; neither overlaps these 20 subjects.

## Approach

Run the adapter's nixfmt — the `nixfmt` from the protector shell's pinned nixpkgs, not a PATH binary — over exactly the 20 table paths. Commit its output unchanged with no hand edits. Then delete the 20 entries from `.protector/expect.nix`, matching by policy and subject and confirming each digest equals the table's, so a drifted expect file is noticed rather than silently half-edited; no re-pinning and no new entries. Formatting changes layout only, so evaluated outputs stay the same.

Rejected: refreshing the 20 digests in place — keeps the waivers and silences the findings, which is what the guardian review exists to remove. Rejected: folding in the 63 overlapping nixfmt files — stales their deadnix digests and duplicates !157.

## Acceptance criteria

- Given the 20 subjects from the spec's Item 1 table, the protector gate with its pinned nixfmt adapter reports no `nixfmt/nixfmt` finding for any of them, and no unexpected finding under any other policy.
- `.protector/expect.nix` holds no `nixfmt/nixfmt` entry for those 20 subjects; every other entry — the remaining 63 `nixfmt/nixfmt` waivers and all `deadnix/*` and `gitlab-ci/*` entries — is unchanged byte for byte (no re-pin, no addition).
- Each of the 20 files is already in the pinned nixfmt's layout: running that formatter on it again produces no change.
- For each of the 20 files, ignoring whitespace, line breaks and commas, the content is identical to main — no expression, default, string or comment text changed.
- Agents and layers evaluate and materialize exactly as on main: the composition checks report the same results and the sample agent build still produces its materialized files.
- No Nix file outside the table subjects is modified by the formatter, and `.protector/stack.nix`, `.protector/flake.nix` and `.protector/flake.lock` are untouched.

## Proof

- **Gate:** the MR's `protector:check` job log shows the 20 `nixfmt/nixfmt` findings gone and no new finding. (The local protector binary cannot evaluate `.protector/stack.nix`, so the job is the evidence.)
- **Formatter:** `nixfmt --check` run with the adapter's binary (from the protector shell's pinned nixpkgs) over the 20 files — record the command, binary source, and exit status 0.
- **Layout-only:** a diff of each of the 20 files against main after stripping whitespace and commas (e.g. `tr -d ' \t\n\r,'` on both sides and comparing) is empty — record the command.
- **Expect file:** the `.protector/expect.nix` diff shows exactly the 20 deletions and no other line changed.
- **Composition:** `bun run test:nix` (which runs `nix flake check -L` and the devops sample build) before and after — same checks pass, same output paths.
- **Scope:** the MR diff lists only the 20 table files and `.protector/expect.nix`.

## Open decisions

None.

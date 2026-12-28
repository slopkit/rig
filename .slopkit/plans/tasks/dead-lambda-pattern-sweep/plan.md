---
title: Dead lambda patterns leave, and their waivers go
status: "status::draft"
kind: task
parent: dead-lambda-bindings-out
blocked_by: [dead-lambda-arguments]
spec: guardian-dead-lambda-cleanup
source_mr_iid: 157
split_from_mr_iid: 157
mr_iid: 179
---
# Dead lambda patterns leave, and their waivers go

**Outcome:** every `deadnix/unused-lambda-pattern` binding in the waived Nix files is deleted, every pattern still accepts the attrset its callers pass, all pattern waivers are deleted from `.protector/expect.nix` (none re-pinned, none replaced by an ignore comment), and the protector gate reports no finding of that policy.
**Spec:** [.slopkit/specs/guardian-dead-lambda-cleanup/SPEC.md](../../specs/guardian-dead-lambda-cleanup/SPEC.md), item 3.
**Epic:** [.slopkit/plans/epics/dead-lambda-bindings-out/plan.md](../../epics/dead-lambda-bindings-out/plan.md), task 2.

## Problem and evidence

On main after task 1 lands, `.protector/expect.nix` still carries 104 `deadnix/unused-lambda-pattern` waivers covering the root flake, the agent and layer flakes and their `default.nix` modules, the `modules/agent` and `modules/harness` modules, and the `modules/agent/tests` fixtures. The shapes repeat: `outputs = { self, ... }:` in a flake whose body never reads `self`, module headers like `{ lib, pkgs, ... }:` or `{ lib, layers, ... }:` that read one binding and leave the other dead, and `pkgs` in the `modules/agent/workspace.nix` line-1 header. The dead name is not always in the first pattern of the file: a module can bind it in a later curried pattern, and a file's single waiver covers every finding deadnix makes in that file under the policy.

Each waiver pins a content digest, so editing any of these files for an unrelated reason leaves a stale waiver, and a reader of a flake or module header has to check whether `self`, `lib`, `pkgs` or `layers` is live before editing. While the waivers stay, a newly added unused binding in these files is silently waived. 62 of the 104 pattern subjects also carry a `nixfmt/nixfmt` waiver pinning a digest of the same file.

Counts and paths are read from current main. Task 1 removes only argument entries, and MR !145 and other merges can move lines, so the developer re-derives the flagged files from the expect entries and the findings at the time of the work.

## In scope

- Every binding deadnix reports under `deadnix/unused-lambda-pattern` in a waived file is deleted from its lambda pattern. The worklist is the finding list (file, binding), not each file's first header; a file with more than one finding under the policy gets all of them.
- A pattern that loses its only binding becomes `{ ... }:`. A closed pattern (no `...`) that loses a binding gains `...`, so the attrset its caller passes still evaluates. A pattern that already has `...` keeps it. An `@name` bind keeps its name; only the dead binding leaves.
- Each edit keeps the file's existing layout: a leading-comma multi-line pattern stays that way, a single-line pattern stays single-line, and no other expression, default or comment changes.
- Every `deadnix/unused-lambda-pattern` expect entry is deleted once its file reports no finding under the policy; never re-pinned, never replaced with a `# nix deadnix: ignore` comment.
- An edited file whose `nixfmt/nixfmt` expect entry reports stale gets only that entry's digest refreshed in place, with the same policy and subject, and the MR names every refreshed entry. The nixfmt entry is not deleted and the file is not formatted.

## Out of scope

- Any `deadnix/unused-lambda-argument` entry or finding; task 1 handled those and they are gone when this starts.
- The `nixfmt/nixfmt` waiver sweep, running nixfmt, and any formatting change.
- The findings carried by MR !145, and any edit to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Replacing a pattern with `_`, or dropping `...` from a pattern that has it.
- Any change to evaluated outputs, generated agent files or CI behaviour.

## Risks and unknowns

- **A closed pattern loses its accepted argument set.** Nix module functions and flake `outputs` functions receive an attrset, and a pattern without `...` rejects keys it does not name, so deleting a binding from `{ self, nixpkgs }:` breaks the call with "unexpected argument". Check: evaluate every touched flake and module (`nix flake show --no-write-lock-file <dir>` for a flake's `outputs`, `bun run test:nix` for the module tree and workspace). Fallback: add `...` to the pattern that lost the binding; never drop it.
- **The dead binding is where the header does not suggest.** It can sit in a later curried pattern, and one expect entry covers all findings for that file and policy. Check: take the binding names from a deadnix run of the adapter's pinned deadnix (the protector shell's, not a PATH binary that may report differently here) or from the gate trace, and re-run on the file until it reports nothing. Fallback: iterate on the `protector:check` job trace; the gate is the authority.
- **Overlap with `nixfmt/nixfmt` waivers.** 62 of the 104 files pin a second digest, and editing the file can make that entry report stale. Check: the gate trace. Fallback: refresh that one digest in place; do not delete the entry and do not format. If the pinned protector offers no single-digest refresh, stop and report the trace instead of hand-editing digests.
- **Root `nix flake check` does not read every touched flake.** It reads agent and layer `default.nix` through the workspace, not their `flake.nix`, so a broken `outputs` header in a touched flake can pass it. Check: evaluate every touched `flake.nix` directly as well as running `bun run test:nix`.
- **The local toolchain cannot prove the gate or the whole Nix tree.** The checkout's protector `0.1.0` rejects `.protector/stack.nix`'s `backends.gitlab-ci.dependsOn`, the session sandbox has no `nix` on PATH, and the CI `test` job is Rust only (it does not run `bun run test:nix`). Check: the MR pipeline's `protector:check` job is the gate proof, and the Nix proof is a recorded run where nix is available. Do not edit the stack to make the local binary run.
- **Entry positions drift.** Match expect entries by policy and subject, never by line number.

## Dependencies

Blocked by the dead lambda arguments task (`dead-lambda-arguments`): it is the walking skeleton that proves gate, expect edit and Nix checks move together, it removes the argument entries first, and its edit to `modules/agent/workspace.nix` lands before this sweep edits that file's header. Nothing else needs to land first.

## Approach

Turn the expect entries' (policy, subject) set into the file list, then take the bindings from the deadnix findings rather than from a header scan. Edit each pattern lexically in the file's own layout, adding `...` where a pattern lost a binding and had none and turning a pattern that lost its only binding into `{ ... }:`. Delete a subject's pattern waiver when its finding is gone; leave every other waiver alone unless the gate reports the nixfmt digest on that file stale, and refresh only that digest. Prove the change in two layers: the gate in the MR pipeline for the waivers and findings, and direct flake evaluation plus `bun run test:nix` for Nix behaviour, compared with main before the epic. No new test is needed, because the change removes unread bindings and the existing checks' unchanged results are the signal.

## Acceptance criteria

- Given `.protector/expect.nix` after this lands, it contains no `deadnix/unused-lambda-pattern` entry and no `deadnix/unused-lambda-argument` entry, no deadnix entry was re-pinned into a new waiver, and every other entry keeps its policy and subject except a `nixfmt/nixfmt` digest refreshed in place on a file this task edited and named in the MR.
- Given any touched file, no binding in its lambda patterns is one the body does not read; a pattern that had `...` still has it; a closed pattern that lost a binding gained `...` and still accepts the attrset its caller passes; a pattern that lost its only binding is `{ ... }:`, not `_`; and no touched file carries a `# nix deadnix: ignore` comment.
- Given a touched file, every expression, default and comment outside the removed binding reads the same as before, and a pattern's layout (leading-comma multi-line or single-line) is kept.
- Given the touched flakes and modules, each evaluates to the same outputs as before the change, and every touched layer and agent flake evaluates directly.
- Given a pipeline on this MR and on main after merge, the protector gate reports no `deadnix/unused-lambda-pattern` finding and no unexpected violation of any other policy.
- Given a new unused lambda binding added to any of these files after merge, the gate reports the finding instead of waiving it.
- The Rust and Bun test results stay unchanged, and no Rust or Bun source changes.

## Proof

- `protector:check` job trace on this MR's pipeline and on main after merge: zero unexpected violations and no `deadnix/unused-lambda-*` entry in the report.
- Diff of `.protector/expect.nix` against the target branch: one deletion per `deadnix/unused-lambda-pattern` entry present when the work started (104 on current main), no addition, no deadnix re-pin; every refreshed `nixfmt/nixfmt` digest appears in the MR's list.
- Diff audit of the touched Nix files: each hunk removes a dead name or adds `...` to a pattern that lost a binding and had none, and a touched leading-comma pattern shows its layout kept; a search of the touched files for `deadnix: ignore` and for patterns replaced with `_` finds nothing.
- `bun run test:nix` output from a checkout with nix, compared with the same run on main before the epic, pasted on the MR; plus the direct evaluation output for every touched `flake.nix` and touched module fixture, with the command and its result.
- CI `test` job result matches the last main pipeline before the epic.

## Open decisions

None.

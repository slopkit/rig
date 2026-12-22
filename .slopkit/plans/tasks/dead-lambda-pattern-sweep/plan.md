---
title: Dead lambda patterns leave, and their waivers go
status: "status::draft"
kind: task
parent: dead-lambda-bindings-out
blocked_by: [dead-lambda-arguments]
spec: guardian-dead-lambda-cleanup
source_mr_iid: 157
split_from_mr_iid: 157
---
# Dead lambda patterns leave, and their waivers go

**Outcome:** every `deadnix/unused-lambda-pattern` binding in the flagged Nix files is deleted, each pattern still accepts its callers, all pattern waivers are removed from `.protector/expect.nix`, and the protector gate reports no finding of that policy.
**Spec:** [.slopkit/specs/guardian-dead-lambda-cleanup/SPEC.md](../../specs/guardian-dead-lambda-cleanup/SPEC.md), item 3.
**Epic:** [.slopkit/plans/epics/dead-lambda-bindings-out/plan.md](../../epics/dead-lambda-bindings-out/plan.md), task 2.

## Problem and evidence

On main after task 1 lands, `.protector/expect.nix` still carries 104 `deadnix/unused-lambda-pattern` waivers covering the root flake, every agent and layer flake and `default.nix`, the `modules/agent` and `modules/harness` modules, and the `modules/agent/tests` fixtures. The common shapes are `outputs = { self, ... }:` in a flake whose body never reads `self`, module headers like `{ lib, pkgs, ... }:` that read one of the two, and `pkgs` in the `modules/agent/workspace.nix` line-1 header.

Each waiver pins a content digest of the file it waives. Touching any of those files for an unrelated reason leaves a stale waiver, and a reader of a flake or module header has to check whether `self`, `lib` or `pkgs` is live before editing. Until the waivers go, a newly added unused binding in these files is also silently waived.

## In scope

- Every binding deadnix reports under `deadnix/unused-lambda-pattern` is deleted from its lambda pattern: flake `outputs` headers, module headers, and the `modules/agent/workspace.nix` line-1 header's `pkgs`.
- A pattern that loses its only binding becomes `{ ... }:` and keeps `...`. A closed pattern (no `...`) that loses a binding gains `...` so its caller's attrset still evaluates. A pattern that already had `...` keeps it.
- Every `deadnix/unused-lambda-pattern` expect entry is deleted, never re-pinned and never replaced with a `# nix deadnix: ignore` comment.
- If an edited file's existing `nixfmt/nixfmt` expect digest reports stale, that digest is refreshed in place with the same policy and subject, and the MR names every refreshed entry. No formatting change.

## Out of scope

- Any `deadnix/unused-lambda-argument` entry or finding; task 1 handled those and they are gone when this task starts.
- Formatting any file, the `nixfmt/nixfmt` waiver sweep, any expression, default or comment change.
- The five findings carried by MR !145 and any edit to the protector layout files (`.protector/stack.nix`, `.protector/flake.nix`, `.protector/flake.lock`).
- Replacing a pattern with `_`, or dropping `...` from a pattern that has it.

## Risks and unknowns

- A closed pattern cannot simply lose a binding. Flake `outputs` functions and module functions receive an attrset, and a pattern without `...` rejects keys it does not name, so deleting `self` from `{ self, nixpkgs }:` without adding `...` breaks evaluation. The check is a direct evaluation of each touched flake and `bun run test:nix`; the fallback is adding `...` to any pattern that lost a binding and had none.
- The root `nix flake check` reads each agent and layer's `default.nix` through the workspace, not its `flake.nix`, so a broken `outputs` header in a touched flake can pass root checks. The check is evaluating every touched layer and agent flake directly; the fallback is fixing the pattern and re-running that evaluation.
- 63 of the 105 flagged files on main also carry a `nixfmt/nixfmt` waiver whose digest pins the same content. If the gate reports a stale nixfmt entry on an edited file, refresh only that digest, and stop and report the gate trace if the pinned protector offers no single-digest refresh rather than hand-editing digests or formatting.
- The local protector binary (`0.1.0`) cannot read the stack, and the session sandbox has no `nix` on PATH. The MR pipeline's `protector:check` job is the gate proof; the direct flake evaluations and `bun run test:nix` run wherever nix is available and their output is pasted on the MR.
- File lists and entry positions drift with MR !145 and other merges. Match expect entries by policy and subject, never by line number, and re-derive the flagged set from the expect entries at the time of the work.

## Dependencies

Blocked by the dead lambda arguments task: its walk proves the gate, expect edit and Nix checks move together, and it removes the argument entries first. This task can otherwise start immediately after it lands.

## Approach

Work through the pattern entries file by file, deleting only the binding deadnix names and adding `...` wherever a pattern lost a binding and had none. Keep each edit lexical: no expression, default or comment changes. Delete each subject's pattern entry as the file is fixed, then prove the whole with the protector gate in the MR pipeline, direct evaluation of every touched layer and agent flake, and `bun run test:nix` compared with main before the epic.

## Acceptance criteria

- Given `.protector/expect.nix` after this lands, it contains no `deadnix/unused-lambda-pattern` entry and no `deadnix/unused-lambda-argument` entry, no deadnix entry was re-pinned, and every other entry keeps its policy and subject except a named `nixfmt/nixfmt` digest refreshed on a file this task edited.
- Given a touched flake or module after this lands, no binding in its lambda patterns is one the body does not read, every pattern that had `...` still has it, a closed pattern that lost a binding gained `...`, and no pattern became `_`.
- Given the touched flakes and modules, each evaluates to the same outputs as before the change, every touched layer and agent flake evaluates directly, and `bun run test:nix` gives the same result as main before the epic.
- Given a pipeline on this MR and the main branch after merge, the protector gate reports no `deadnix/unused-lambda-pattern` finding and no unexpected violation of any other policy.
- Given a new unused lambda binding added to any of these files after merge, the gate reports the finding instead of waiving it.
- No touched file gains a `# nix deadnix: ignore` comment.

## Proof

- The `protector:check` job on this MR's pipeline and on main after merge, with its trace showing zero unexpected violations and no `deadnix/unused-lambda-*` entry.
- `git diff origin/main -- .protector/expect.nix`: only pattern entry deletions for the files changed, no addition and no deadnix re-pin, with any refreshed `nixfmt/nixfmt` digest listed in the MR.
- `git diff` of the Nix files: every hunk removes a dead name or adds `...` to a pattern that lost a binding, and a search across the touched files for `deadnix: ignore` and patterns replaced with `_` finds nothing.
- Direct evaluation output for every touched layer and agent flake, and `bun run test:nix` output compared with the same run on main before the epic, pasted on the MR.
- The CI `test` job results match the last main pipeline before the epic, with no Rust or Bun source changes.

## Open decisions

None.

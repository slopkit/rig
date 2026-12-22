---
title: Dead lambda arguments leave, and their two waivers go
status: "status::draft"
kind: task
parent: dead-lambda-bindings-out
blocked_by: []
spec: guardian-dead-lambda-cleanup
source_mr_iid: 157
split_from_mr_iid: 157
mr_iid: 175
---
# Dead lambda arguments leave, and their two waivers go

**Outcome:** the two `deadnix/unused-lambda-argument` findings are fixed, the chromium overlay's top-level argument and the workspace module's `catalogAgents` lambda read only names they use, both expect entries are deleted, and the protector gate reports no finding of that policy.
**Spec:** [.slopkit/specs/guardian-dead-lambda-cleanup/SPEC.md](../../specs/guardian-dead-lambda-cleanup/SPEC.md), items 1 and 2. Those item texts swap the two policies against current deadnix output; this task follows the findings the epic lists: `final` in the chromium overlay and `name` in the workspace `catalogAgents` lambda are the argument findings, and the workspace module header `pkgs` belongs to the pattern sweep.
**Epic:** [.slopkit/plans/epics/dead-lambda-bindings-out/plan.md](../../epics/dead-lambda-bindings-out/plan.md), task 1.

## Problem and evidence

`.protector/expect.nix` carries two `deadnix/unused-lambda-argument` waivers. One is on `layers/chromium/slim-gst-overlay.nix`, where the top-level `final: prev:` header never reads `final`. The other is on `modules/agent/workspace.nix`, where the `catalogAgents` `lib.mapAttrs` lambda binds `name` and never reads it.

Each entry pins a content digest for its file, so any unrelated edit to either file leaves a stale waiver. The chromium fix is the two-file walking skeleton that proves the gate, the expect edit and the Nix checks move together before the 104-file pattern sweep runs.

## In scope

- In `layers/chromium/slim-gst-overlay.nix`, the unused top-level argument `final` becomes `_final`. `_gfinal` inside `overrideScope` stays as it is, because deadnix does not report it and the epic keeps it unchanged.
- In `modules/agent/workspace.nix`, the `catalogAgents` `mapAttrs` lambda no longer binds `name`. The line-1 module header and its `pkgs` binding are untouched; that is the pattern sweep's work.
- Both `deadnix/unused-lambda-argument` entries are deleted from `.protector/expect.nix`, never re-pinned.
- If either edit makes that file's existing `nixfmt/nixfmt` expect digest report stale, the digest is refreshed in place with the same policy and subject, and the MR names every refreshed entry. No formatting change.

## Out of scope

- Every `deadnix/unused-lambda-pattern` entry and finding, including `pkgs` in the `modules/agent/workspace.nix` header. Those stay waived until the pattern sweep task.
- Formatting any file, or the separate `nixfmt/nixfmt` waiver sweep.
- The five findings carried by MR !145, any expression, default or comment change, and any edit to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Adding a `# nix deadnix: ignore` comment in place of a waiver.

## Risks and unknowns

- The local protector binary (`0.1.0`) rejects `.protector/stack.nix` and cannot run the gate, and the session sandbox has no `nix` on PATH. The MR pipeline's `protector:check` job is the gate proof; a direct `nix eval` of the chromium layer and the workspace module from a checkout with nix is the evaluation proof. If neither is available locally, the MR relies on the pipeline and records that.
- A refreshed `nixfmt/nixfmt` entry only happens if the pipeline reports it stale. If the pinned protector offers no way to refresh one digest without rewriting the list, stop and report the gate trace rather than hand-editing digests or formatting files.
- Entry positions shift with MR !145 and other edits. Match and delete expect entries by policy and subject, never by line number.

## Dependencies

None. This task lands before the pattern sweep, so that sweep runs on a tree with no `deadnix/unused-lambda-argument` entries left.

## Approach

Keep the edits lexical: a rename of the chromium positional argument to `_final`, and removal of the one unread binding from the `catalogAgents` lambda. Delete the two expect lines. Run the full protector gate in the MR pipeline and compare the expect diff against the epic's diff rule: deletions only for argument entries, plus a named digest refresh if the gate demands one.

## Acceptance criteria

- Given the chromium overlay after this lands, its top-level lambda argument is `_final`, `_gfinal` inside `overrideScope` is unchanged, and the layer evaluates to the same outputs as before.
- Given the workspace module after this lands, the `catalogAgents` lambda binds no unused name and the module produces the same outputs as before; its line-1 header still reads as before this task.
- Given `.protector/expect.nix` after this lands, it contains no `deadnix/unused-lambda-argument` entry, no deadnix entry was re-pinned, and every other entry keeps its policy and subject except a named `nixfmt/nixfmt` digest refreshed on a file this task edited.
- Given a pipeline on this MR and the main branch after merge, the protector gate reports no `deadnix/unused-lambda-argument` finding and no unexpected violation of any other policy.
- No touched file gains a `# nix deadnix: ignore` comment, and neither lambda replaces a pattern with `_`.

## Proof

- The `protector:check` job on this MR's pipeline and on main after merge, with its trace showing zero unexpected violations and no `deadnix/unused-lambda-argument` entry.
- `git diff origin/main -- .protector/expect.nix`: exactly the two argument entries deleted, no addition and no deadnix re-pin, and any refreshed `nixfmt/nixfmt` digest called out in the MR.
- `git diff` of the two touched Nix files showing only the `_final` rename and the `catalogAgents` binding removal, and a search across them for `deadnix: ignore` finding nothing.
- Evaluation output for the chromium layer and the workspace module before and after, pasted on the MR, with a note that the root flake check does not read layer `flake.nix` files and the direct evaluation covers them.

## Open decisions

None.

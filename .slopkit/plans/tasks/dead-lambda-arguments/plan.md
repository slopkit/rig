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

**Outcome:** both `deadnix/unused-lambda-argument` findings are fixed by giving the two dead positional arguments underscore names deadnix ignores, both expect entries are deleted, the files evaluate to the same outputs as before, and the protector gate reports no finding of that policy.
**Spec:** [.slopkit/specs/guardian-dead-lambda-cleanup/SPEC.md](../../../specs/guardian-dead-lambda-cleanup/SPEC.md), items 1 and 2. Those item texts swap the two policies against current deadnix output; this task follows the findings the epic lists: the chromium overlay's top-level argument and the workspace module's `catalogAgents` first argument are the argument findings, and the workspace module header's `pkgs` belongs to the pattern sweep.
**Epic:** [.slopkit/plans/epics/dead-lambda-bindings-out/plan.md](../../epics/dead-lambda-bindings-out/plan.md), task 1.

## Problem and evidence

`.protector/expect.nix` carries two `deadnix/unused-lambda-argument` waivers. One is on `layers/chromium/slim-gst-overlay.nix`: the top-level `final: prev:` header never reads `final`, while `_gfinal` inside `overrideScope` is already underscore-prefixed and not reported. The other is on `modules/agent/workspace.nix`: the `catalogAgents` `lib.mapAttrs` function binds `name` as its first argument and never reads it (`module` is used, `name` is not).

Each waiver pins a content digest, so any unrelated edit to either file leaves its waiver stale; both files are in the 63-file overlap that also carries a `nixfmt/nixfmt` waiver for the same subject, so editing either one touches two waivers. The chromium fix is the two-file walking skeleton that proves the gate, the expect edit and the Nix checks move together before the 104-file pattern sweep runs.

## In scope

- The chromium overlay's top-level positional argument is renamed to an underscore form (`_final`) that deadnix ignores; its arity, `prev` and body are unchanged, and `_gfinal` inside `overrideScope` stays as it is.
- The `catalogAgents` function's unused first argument is renamed to an underscore name (`_` or `_name`); the function keeps both positional arguments, the same arity and the same output. The line-1 module header and its `pkgs` binding are untouched; that is the pattern sweep's work.
- Both `deadnix/unused-lambda-argument` entries are deleted from `.protector/expect.nix`, never re-pinned.
- Any `nixfmt/nixfmt` entry on either edited subject that the gate reports stale is refreshed in place with the same policy and subject, and the MR names every refreshed entry. No formatting change.

## Out of scope

- Every `deadnix/unused-lambda-pattern` entry and finding, including `pkgs` in the `modules/agent/workspace.nix` header. Those stay waived until the pattern sweep task.
- Formatting any file, or the separate `nixfmt/nixfmt` waiver sweep.
- The five findings carried by MR !145, any expression, default or comment change, and any edit to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Adding a `# nix deadnix: ignore` comment in place of a waiver, dropping either positional argument instead of renaming it, or replacing any lambda pattern with `_`.

## Risks and unknowns

- **Both edited files carry a `nixfmt/nixfmt` waiver for the same subject today, so both digests are likely to go stale.** Check: the MR pipeline's `protector:check` trace names the stale entries with their policy, subject and the digest it expects. Fallback: refresh only the digest the gate reports for that subject, using the tooling the pinned protector provides, and name each refreshed entry on the MR. If the pinned protector offers no way to refresh one digest without rewriting the list, stop and report the gate trace rather than hand-computing digests or formatting the file.
- **The local gate and Nix are not available everywhere the task runs.** The local protector binary (`0.1.0`) rejects `.protector/stack.nix` (`Unknown field backends.gitlab-ci.dependsOn`), and the session sandbox has no nix on PATH. Check: the MR pipeline's `protector:check` job is the gate proof; evaluation runs from a checkout with nix. Fallback: if neither runs where the developer works, paste the pipeline trace and record that the evaluation ran in CI or was not run; do not edit `.protector/stack.nix` to make the local binary work.
- **The chromium layer cannot be built in the session or CI.** It is an hour-long source build and sets `publish = false`. Check: the evaluation proof compares evaluated output (derivation paths, the overlay's resulting package set) before and after, not a build; the root `nix flake check` also evaluates the chromium catalog entry. Fallback: if evaluation of the chromium package set cannot run outside CI, record the `protector:check` and `nix flake check` results and say the direct evaluation did not run.
- **Renaming a positional argument is not the same as dropping it.** Both functions are curried positional lambdas (`final: prev:` and `name: module:`); dropping an argument would change arity and break `pkgs.extend` and `lib.mapAttrs`. Check: both files' evaluated outputs and the workspace engine checks match main. Fallback: if any caller shape changes, revert rather than restructure the lambda.
- **Entry positions shift with MR !145 and other edits.** Match and delete expect entries by policy and subject, never by line number.

## Dependencies

None. This task lands before the pattern sweep, so that sweep runs on a tree with no `deadnix/unused-lambda-argument` entries left. MR !145 and the sibling pattern task touch other lines of `.protector/expect.nix`; matching by policy and subject keeps them independent.

## Approach

Rename the two dead positional arguments to underscore forms deadnix ignores, leaving arity, call shape and body alone; delete the two argument entries; let the gate report whether either file's `nixfmt/nixfmt` digest went stale and refresh only what it names. Deadnix treats a leading underscore as intentional, so the finding disappears without a waiver, a comment or a restructuring of either lambda. Rejected: dropping the parameters (changes arity), re-pinning deadnix entries or adding `# nix deadnix: ignore` comments (keeps the waiver the epic removes), and formatting the files (out of scope).

## Acceptance criteria

- Given the chromium overlay after this lands, its top-level lambda takes the same two arguments and evaluates to the same outputs as before, its first argument is `_final`, `_gfinal` inside `overrideScope` is unchanged, and no `deadnix/unused-lambda-argument` finding remains in the file.
- Given the workspace module after this lands, the `catalogAgents` function takes the same two arguments and produces the same catalog outputs as before, its first argument carries an underscore name, its line-1 header still reads as before this task, and no `deadnix/unused-lambda-argument` finding remains in the file.
- Given `.protector/expect.nix` after this lands, it contains no `deadnix/unused-lambda-argument` entry, no deadnix entry was re-pinned, and every other entry keeps its policy and subject except a named `nixfmt/nixfmt` digest refreshed on one of the two edited subjects.
- Given a pipeline on this MR and on main after merge, the protector gate reports no `deadnix/unused-lambda-argument` finding and no unexpected violation of any other policy.
- Neither touched file gains a `# nix deadnix: ignore` comment, no positional argument was dropped, and no lambda pattern was replaced with `_`.

## Proof

- The `protector:check` job on this MR's pipeline and on main after merge, with its trace showing zero unexpected violations and no `deadnix/unused-lambda-argument` entry.
- `git diff origin/main -- .protector/expect.nix`: exactly the two argument entries deleted, no deadnix re-pin, and any refreshed `nixfmt/nixfmt` digest (with its subject and the gate line that reported it) called out on the MR.
- `git diff` of the two touched Nix files showing only the two argument renames, and a search across them for `deadnix: ignore` finding nothing.
- Evaluated output for the chromium overlay's package set and the workspace module before and after, pasted on the MR, with a note that the chromium comparison is an evaluation (it builds from source for an hour and is not built here) and that the root `nix flake check` reads catalog entries rather than the layer's `flake.nix`.
- `bun run test:nix` output before and after from a checkout with nix: the engine checks in `modules/agent/flake.nix` import the workspace module, so the workspace module's results are covered there; the same checks pass and the devops sample build gives the same output.

## Open decisions

None.

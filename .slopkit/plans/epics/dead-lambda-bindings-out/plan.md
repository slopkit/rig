---
title: Dead lambda bindings leave the Nix tree
status: "status::draft"
kind: epic
spec: guardian-dead-lambda-cleanup
source_mr_iid: 156
split_from_mr_iid: 156
mr_iid: 157
---
# Dead lambda bindings leave the Nix tree

**Outcome:** Every `deadnix/unused-lambda-argument` and `deadnix/unused-lambda-pattern` finding waived in `.protector/expect.nix` is fixed and its waiver is deleted rather than re-pinned, and the protector gate reports no finding of either policy. Every other expect entry keeps its policy and subject. The Nix evaluation, the generated agent images and the workspace outputs stay unchanged.

**Spec:** `.slopkit/specs/guardian-dead-lambda-cleanup/SPEC.md` (merged, spec MR !156). The per-item digests and the refactor rule live there. Its item 1 and item 2 wording predates current main and swaps the two `modules/agent/workspace.nix` policies; this plan follows what deadnix reports today.

**Delivery shape:** small per file; one task for the `deadnix/unused-lambda-argument` findings, one task for the `deadnix/unused-lambda-pattern` sweep. `modules/agent/workspace.nix` carries one entry of each kind, which is the only shared file.

## Problem and evidence

On current main after the memory layer split, `.protector/expect.nix` holds 192 waivers:

| policy | entries |
| --- | --- |
| `deadnix/unused-lambda-pattern` | 104 |
| `nixfmt/nixfmt` | 83 |
| `deadnix/unused-lambda-argument` | 2 |
| `deadnix/unused-let-binding`, `gitlab-ci/no_heredocs`, `gitlab-ci/shellcheck` | 1 each |

The memory layer split already removed two pattern waivers and one nixfmt waiver from the earlier count. Counts and line numbers drift, so tasks match waivers by policy and subject, never by position.

The three remaining non-lambda entries are on open MR !145, which also carries two unused crates in the Cargo manifests. The `nixfmt/nixfmt` entries are a separate formatting sweep.

The two `unused-lambda-argument` findings are:

- `layers/chromium/slim-gst-overlay.nix` line 5: the top-level overlay header `final: prev:` never reads `final`. `_gfinal` inside `overrideScope` is not reported by deadnix and stays as it is.
- `modules/agent/workspace.nix`: `name` in the `catalogAgents` `lib.mapAttrs (name: module: …)` lambda is never read. The `pkgs` binding in `{ lib, pkgs, ... }:` is a lambda pattern finding, not an argument finding.

The `unused-lambda-pattern` findings cover the root flake, the agent and layer flakes, `default.nix`, the `modules/agent` and `modules/harness` modules, and the `modules/agent/tests` fixtures. The common shapes are `outputs = { self, ... }:` in a flake that never reads `self`, module headers like `{ lib, pkgs, ... }:` that read one of the two, and `pkgs` in the `modules/agent/workspace.nix` header.

Each entry pins a content digest. Editing any flagged file for an unrelated reason makes its waiver stale, so the file costs a re-pin every time someone touches it. 63 of the 105 flagged files also carry an `nixfmt/nixfmt` waiver, which pins a digest of the same edited content; both argument files are in that overlap. A reviewer reading the `modules/agent/workspace.nix` header has to check whether `pkgs` is real before changing it.

## What the epic delivers

- Every flake and module header in the tree names only the bindings its body reads, so a reader does not check whether `self`, `lib` or `pkgs` is live before editing. The chromium overlay's top-level `final` becomes `_final` and `_gfinal` is untouched; the workspace module header drops `pkgs` and the `catalogAgents` lambda drops `name`. A closed pattern that loses a binding gains `...`, so a flake `outputs` function or module function whose caller passes the full argument attrset still evaluates.
- `.protector/expect.nix` contains no entry with policy `deadnix/unused-lambda-argument` or `deadnix/unused-lambda-pattern`. No deadnix entry is re-pinned with a new digest, and no entry is replaced with a `# nix deadnix: ignore` comment. Every other entry keeps its policy and subject; if an edit makes a file's `nixfmt/nixfmt` digest stale, that digest is refreshed in place and the MR lists the entry, with no formatting change.
- `protector check --dir . --gate ci` reports no `deadnix/unused-lambda-argument` and no `deadnix/unused-lambda-pattern` finding, and no unexpected violation of any kind.
- A new unused lambda binding in any of those files fails the gate, because nothing waives it any more.
- The Nix evaluation and the generated agent outputs are unchanged: `nix flake check` and `bun run test:nix` give the same result as before, every touched layer or agent flake evaluates, and the touched modules produce the same outputs.

## Out of scope

- The `nixfmt/nixfmt` waivers and any formatting change.
- The five findings on open MR !145: `gitlab-ci/no_heredocs` and `gitlab-ci/shellcheck` on `.gitlab-ci.yml`, `deadnix/unused-let-binding` on `modules/agent/options.nix`, and the two unused Cargo crates. If !145 removes those entries first, match waivers by policy and subject, never by line number.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`. The comments in the spec's Further notes about the local protector binary stay as written.
- Any change to evaluated outputs, generated agent files, or CI behaviour. No expression, default or comment changes; only dead names leave the lambda patterns, plus `...` where a closed pattern must keep accepting its callers.
- Replacing a pattern with `_` or dropping `...`. A pattern that loses its only binding becomes `{ ... }:`, never `_`.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | Dead lambda arguments leave, and their two waivers go | — | The chromium overlay's top-level `final` becomes `_final` with `_gfinal` untouched, the `catalogAgents` lambda no longer binds `name`, both `deadnix/unused-lambda-argument` entries are deleted, and the gate reports no finding of that policy |
| 2 | Dead lambda patterns leave, and their waivers go | 1 | Every `deadnix/unused-lambda-pattern` binding is deleted, including `pkgs` from the workspace module header; patterns that lost their only binding are `{ ... }:`, closed patterns that lost a binding gained `...`, every pattern entry is deleted, and the gate reports no finding of that policy |

Task 1 is a walking skeleton: the smallest change that proves the gate, the expect edit and the Nix checks move together, on two files a reviewer can read in one sitting.

## Risks that shape the split

- **One file appears in both tasks, with the policies the other way round from the spec.** `modules/agent/workspace.nix` carries the `deadnix/unused-lambda-argument` entry for `name` in the `catalogAgents` `mapAttrs` lambda and the `deadnix/unused-lambda-pattern` entry for `pkgs` in the `{ lib, pkgs, ... }:` module header at line 1. Task 1 edits the `catalogAgents` lambda and deletes the argument entry; task 2 edits the line-1 header and deletes the pattern entry. Task 2 is still blocked by task 1: task 1 is the walking skeleton and lands first, so the 104-file pattern sweep runs on a tree where the argument entries are already gone. The order also keeps the line-1 header edit, which shifts every line below it in that file, from moving the `catalogAgents` lambda and the argument expectation before task 1 begins.
- **A closed pattern cannot simply lose a binding.** Flake `outputs` functions and module functions receive an attrset, and a pattern without `...` rejects keys it does not name. Deleting an unused binding from `{ self, nixpkgs }:`, or from a module header like `{ agent, skills, hooks, models }:`, makes the call fail with "function 'outputs' called with unexpected argument 'self'". Task 2 adds `...` to any pattern that loses a binding and has none, keeps an existing `...`, and never drops it. Task 1's workspace header already ends in `...`; its chromium argument is positional and the accepted unused form is `_final`, not a pattern replacement of `_gfinal`.
- **Most of the flagged files also carry an `nixfmt/nixfmt` waiver, and each waiver pins a digest of the content it waives.** 63 of the 105 files on current main are in that overlap, including both argument files. Editing the file can make that nixfmt entry report as stale. Neither task may format the file or delete the nixfmt entry. If the gate reports a stale nixfmt entry on a file the task edited, the task refreshes only that entry's digest (same policy and subject, no new entry) and lists every refreshed entry in the MR. If the pinned protector offers no way to refresh a single digest without rewriting the list, stop and report the gate trace instead of hand-editing digests or formatting the file.
- **Line numbers in the spec and this plan are pointers, not identifiers.** MR !145 and the memory layer split both move this range. Both tasks identify expect entries and findings by policy and subject, so a shift from either landing first costs nothing.
- **The gate must stay green between tasks.** Task 1 deletes only argument entries and fixes only argument findings; the pattern waivers stay until task 2. Task 1 must not touch another file's pattern, and task 2 must not touch the argument entries. Task 1 absorbs this risk by running the full gate before it lands.
- **The local toolchain cannot prove the gate or all the flakes.** The checkout's protector `0.1.0` rejects `.protector/stack.nix`'s `backends.gitlab-ci.dependsOn` field, the session sandbox has no `nix` on `PATH`, and no CI job runs `bun run test:nix` today; the MR pipeline's `protector:check` job and the default-branch pipeline are the authority for the gate, and the Nix evaluation proof is a command the developer runs where nix is available. The root `nix flake check` reads each agent and layer's `default.nix` through the workspace, not its `flake.nix`, so a broken `outputs` header in a touched layer or agent flake can slip past root checks. Task 2 evaluates every touched layer and agent flake directly and records the output on the MR.

## Acceptance criteria

- Given `.protector/expect.nix` on main before the epic and after task 2, when a reviewer compares them, every `deadnix/unused-lambda-argument` and `deadnix/unused-lambda-pattern` entry is gone, and every other entry keeps its policy and subject. Only a digest on a file a task edited may differ, and the MR names each one.
- When CI runs the protector gate on the main branch after each task lands, it reports no `deadnix/unused-lambda-argument` and no `deadnix/unused-lambda-pattern` finding and no unexpected violation of any other policy.
- Given a file that task 1 or task 2 touched, when a reader opens its flake or module header, no binding in the pattern is one the body does not read. The chromium top-level argument is `_final` with `_gfinal` untouched, the workspace module header no longer names `pkgs`, the `catalogAgents` lambda no longer names `name`, every pattern that had `...` still has it, a closed pattern that lost a binding gained `...` and still evaluates, and no pattern became `_`.
- Given the chromium overlay and the workspace module after task 1, when someone evaluates that layer and that module, the outputs are the same as before the change.
- Given the full tree after task 2, when the Nix evaluation checks run and CI runs the existing Rust and Bun test jobs, every result matches the run before the epic, and every touched layer and agent flake evaluates.
- Given a new file with an unread lambda binding added after the epic, when the gate runs, the finding is reported instead of being waived.

## Proof

- The `protector:check` job on each task's MR pipeline, and on the main pipeline after it merges, with its trace showing zero unexpected violations and no `deadnix/unused-lambda-*` entry. The local protector `0.1.0` cannot read the stack, so its output is not proof and `.protector/stack.nix` is not edited to make it run.
- `git diff origin/main -- .protector/expect.nix` for each task: deletions match that task's deadnix policy for the files it changed (argument entries for task 1, pattern entries for task 2); no addition and no deadnix re-pin. Any refreshed `nixfmt/nixfmt` digest appears in the list the MR calls out.
- `git diff` of the Nix files in each task: each hunk removes a dead name from a lambda pattern, renames the chromium overlay's `final` to `_final` with `_gfinal` untouched, adds `...` to a pattern that lost a binding and had none, or removes `name` from the `catalogAgents` lambda, and nothing else. A search across the touched files for `deadnix: ignore` comments and for patterns replaced with `_` shows neither was introduced.
- `bun run test:nix` output from a checkout with nix (which runs `nix flake check -L` and builds the devops agent), compared with the same run on main before the epic, pasted into the MR. Each touched layer and agent flake is evaluated directly (for example `nix flake show --no-write-lock-file <flake dir>` or a `nix eval` of its outputs), because the root flake check does not read their `flake.nix`.
- The CI `test` job results for each task match the last main pipeline before the epic; no Rust or Bun source changes.

## Open decisions

None. The spec settled the two-task shape, the refactor rule, and the out-of-scope list, with the item 1 and item 2 findings corrected above against current main.

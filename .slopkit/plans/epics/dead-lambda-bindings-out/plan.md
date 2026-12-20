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

**Outcome:** Every dead lambda binding deadnix reports in the 108 files covered by `.protector/expect.nix` lines 3 to 110 is deleted, the 108 waivers that hid them are deleted rather than re-pinned, and the protector gate reports no `deadnix/unused-lambda-argument` or `deadnix/unused-lambda-pattern` finding. The flake evaluation, the generated agent images and the workspace outputs are byte-identical to today.

**Spec:** `.slopkit/specs/guardian-dead-lambda-cleanup/SPEC.md` (merged, spec MR !156). The per-item digests and the refactor rule live there.

**Delivery shape:** small per file, 108 files, one epic with two tasks, one per deadnix policy. The spec names the same two tasks.

## Problem and evidence

`.protector/expect.nix` holds 195 waivers. Counting by policy:

| policy | entries |
| --- | --- |
| `deadnix/unused-lambda-pattern` | 106 |
| `nixfmt/nixfmt` | 84 |
| `deadnix/unused-lambda-argument` | 2 |
| `deadnix/unused-let-binding`, `gitlab-ci/no_heredocs`, `gitlab-ci/shellcheck` | 1 each |

The five non-dead-lambda waivers already ride on open MR !145. The 84 nixfmt waivers are a separate formatting sweep. What is left is 108 dead lambda waivers, lines 3 to 110 of the file.

Two of those are `unused-lambda-argument`. `layers/chromium/slim-gst-overlay.nix` line 16 binds `_gfinal` in `overrideScope (_gfinal: gprev: …)` and never reads it; the name survives only because deadnix flags any unused scope argument, underscore or not. `modules/agent/workspace.nix` line 1 is `{ lib, pkgs, ... }:` while the body uses `lib` only, so every workspace flake that imports `rig.lib.workspace` reads a module signature that names `pkgs` for no reason.

The other 106 are `unused-lambda-pattern`, scattered over the root flake, every agent and layer flake, `default.nix`, the `modules/agent` and `modules/harness` modules, and the `modules/agent/tests` fixtures. The common shapes are `outputs = { self, ... }:` in a flake that never reads `self`, module headers like `{ lib, pkgs, ... }:` that read one of the two, and the `name` binding in `catalogAgents` in `modules/agent/workspace.nix` line 134.

Each entry pins a content digest. Editing any of those 108 files for an unrelated reason makes the waiver stale, so the file costs a re-pin every time someone touches it. And a reviewer reading either of the two `modules/agent/workspace.nix` entries has to check whether the named binding is real before changing the header.

## What the epic delivers

- Every flake and module header in the tree names only the bindings its body reads, so a reader does not check whether `self`, `lib` or `pkgs` is live before editing.
- `.protector/expect.nix` drops from 195 entries to 87, and every deleted entry belongs to one of the two deadnix lambda policies. No entry is re-pinned with a new digest, and no entry is replaced with a `# nix deadnix: ignore` comment.
- `protector check --dir . --gate ci` reports no `deadnix/unused-lambda-argument` and no `deadnix/unused-lambda-pattern` finding, and no unexpected violation of any kind.
- A new unused lambda binding in any of those files fails the gate, because nothing waives it any more.
- The Nix evaluation and the generated agent images are unchanged: `nix flake check` and `bun run test:nix` give the same result as before, and the workspace flake evaluates to the same outputs.

## Out of scope

- The 84 `nixfmt/nixfmt` waivers. Formatting is its own sweep.
- The five waivers on open MR !145: `gitlab-ci/no_heredocs` and `gitlab-ci/shellcheck` on `.gitlab-ci.yml`, `deadnix/unused-let-binding` on `modules/agent/options.nix`, and the two unused Cargo crates. If !145 removes those lines first, the line numbers in this plan shift; match entries by policy and subject, never by line number.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`. The comments in the spec's Further notes about the local protector binary stay as written.
- Any change to evaluated outputs, generated agent files, or CI behaviour. No expression, default or comment changes; only dead names leave the lambda patterns.
- Replacing a pattern with `_` or dropping `...`. A pattern that loses its only binding becomes `{ ... }:`. 

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | The two dead lambda arguments leave, and their two waivers go | — | `protector check --gate ci` reports no `deadnix/unused-lambda-argument` finding; the chromium overlay scope lambda and the workspace module header no longer name an unused argument; lines 3 and 4 of `.protector/expect.nix` are deleted |
| 2 | The 106 dead lambda patterns leave, and their 106 waivers go | 1 | `protector check --gate ci` reports no `deadnix/unused-lambda-pattern` finding; lines 5 to 110 of `.protector/expect.nix` are deleted rather than re-pinned; the Nix checks and the workspace outputs match |

Task 1 is a walking skeleton: the smallest change that proves the gate, the expect edit and the Nix checks move together, on two files a reviewer can read in one sitting.

## Risks that shape the split

- **One file appears in both tasks.** `modules/agent/workspace.nix` has an `unused-lambda-argument` entry at line 4 (module header `pkgs`) and an `unused-lambda-pattern` entry at line 108 (`name` in `catalogAgents`). Task 1 edits line 1 of that file, which shifts every line below it, and both tasks delete adjacent lines from `.protector/expect.nix`. Ordering task 2 after task 1 lets the second task start from the file as task 1 left it and run one clean gate check over the remaining 106. That is why task 2 is blocked by task 1 even though the two policy families are otherwise independent.
- **Line numbers in the spec are pointers, not identifiers.** MR !145 sits next to this range. Both tasks identify expect entries by policy and subject, so a shift from either MR landing first costs nothing.
- **The gate must stay green between tasks.** Task 1 deletes only entries whose finding it also fixes; the pattern waivers for the 106 files stay until task 2. Task 1 must not touch another file's pattern, and task 2 must not touch the argument entries. Task 1 absorbs this risk by running the full gate before it lands.
- **The local protector binary may not run the stack.** The spec records that the checkout's protector `0.1.0` rejects `.protector/stack.nix`'s `backends.gitlab-ci.dependsOn` field. CI's `protector check` job is then the proof; a task that cannot run the gate locally says so and relies on the job, and does not edit the stack file to make the local binary happy.

## Acceptance criteria

- Given `.protector/expect.nix` on main before the epic and after task 2, when a reviewer compares them, the 108 entries with policy `deadnix/unused-lambda-argument` or `deadnix/unused-lambda-pattern` are gone, and the 87 remaining entries are byte-identical.
- When CI runs the protector gate on the main branch after each task lands, it reports no `deadnix/unused-lambda-argument` and no `deadnix/unused-lambda-pattern` finding and no unexpected violation of any other policy.
- Given a file that task 1 or task 2 touched, when a reader opens its flake or module header, no binding in the pattern is one the body does not read, and every pattern that lost a binding still ends in `...`. No pattern became `_`.
- Given the chromium overlay and the workspace module after task 1, when someone evaluates that layer and that module, the outputs are the same as before the change.
- Given the full tree after task 2, when CI runs `nix flake check`, `bun run test:nix`, and the existing Rust and Bun test jobs, every result matches the run before the epic.
- Given a new file with an unread lambda binding added after the epic, when the gate runs, the finding is reported instead of being waived.

## Proof

- The protector gate job on each task's MR, and on the main pipeline after it merges, with its output showing zero unexpected violations.
- `git diff origin/main -- .protector/expect.nix` for each task: the diff is deletions only, and the deleted entries match the files the task changed.
- `git diff` of the Nix files in each task: each hunk removes a name from a lambda pattern, or the two argument fixes in task 1, and nothing else.
- `bun run test:nix` and the CI `test` job results for each task, compared with the last main pipeline before the epic.
- A search across the touched files for `deadnix: ignore` comments and for patterns replaced with `_`, showing neither was introduced.

## Open decisions

None. The spec settled the two-task shape, the refactor rule, and the out-of-scope list.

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

**Outcome:** Every dead lambda binding deadnix reports in the 108 files whose waivers sit in `.protector/expect.nix` lines 3 to 110 is deleted, the 108 deadnix waivers are deleted rather than re-pinned, and the protector gate reports no `deadnix/unused-lambda-argument` or `deadnix/unused-lambda-pattern` finding. The Nix evaluation, the generated agent images and the workspace outputs stay unchanged.

**Spec:** `.slopkit/specs/guardian-dead-lambda-cleanup/SPEC.md` (merged, spec MR !156). The per-item digests and the refactor rule live there.

**Delivery shape:** small per file, 108 files total; one task for the two `unused-lambda-argument` findings, one task for the 106-file `unused-lambda-pattern` sweep. `modules/agent/workspace.nix` carries one entry of each kind, which is the only shared file.

## Problem and evidence

`.protector/expect.nix` holds 195 waivers. Counting by policy:

| policy | entries |
| --- | --- |
| `deadnix/unused-lambda-pattern` | 106 |
| `nixfmt/nixfmt` | 84 |
| `deadnix/unused-lambda-argument` | 2 |
| `deadnix/unused-let-binding`, `gitlab-ci/no_heredocs`, `gitlab-ci/shellcheck` | 1 each |

The five findings on open MR !145 are those last three entries plus two unused crates in the Cargo manifests. The 84 nixfmt waivers are a separate formatting sweep. What is left is 108 dead lambda waivers, lines 3 to 110 of the file.

Two of those are `unused-lambda-argument`. `layers/chromium/slim-gst-overlay.nix` line 16 binds `_gfinal` in `overrideScope (_gfinal: gprev: …)` and never reads it; the name survives only because deadnix flags any unused scope argument, underscore or not. `modules/agent/workspace.nix` line 1 is `{ lib, pkgs, ... }:` while the body uses `lib` only, so every workspace flake that imports `rig.lib.workspace` reads a module signature that names `pkgs` for no reason.

The other 106 are `unused-lambda-pattern`, scattered over the root flake, every agent and layer flake, `default.nix`, the `modules/agent` and `modules/harness` modules, and the `modules/agent/tests` fixtures. The common shapes are `outputs = { self, ... }:` in a flake that never reads `self`, module headers like `{ lib, pkgs, ... }:` that read one of the two, and the `name` binding in `catalogAgents` in `modules/agent/workspace.nix` line 134.

Each entry pins a content digest. Editing any of those 108 files for an unrelated reason makes the waiver stale, so the file costs a re-pin every time someone touches it. 64 of the 108 subjects also carry an `nixfmt/nixfmt` waiver, which pins a digest of the same edited content. And a reviewer reading either of the two `modules/agent/workspace.nix` entries has to check whether the named binding is real before changing the header.

## What the epic delivers

- Every flake and module header in the tree names only the bindings its body reads, so a reader does not check whether `self`, `lib` or `pkgs` is live before editing. A closed pattern that loses a binding gains `...`, so a flake `outputs` function or module function whose caller passes the full argument attrset still evaluates.
- `.protector/expect.nix` drops from 195 entries to 87, and every deleted entry belongs to one of the two deadnix lambda policies. No deadnix entry is re-pinned with a new digest, and no entry is replaced with a `# nix deadnix: ignore` comment. The 84 `nixfmt/nixfmt` entries keep their policy and subject; if an edit makes a file's nixfmt digest stale, that digest is refreshed in place and the MR lists the entry, with no formatting change.
- `protector check --dir . --gate ci` reports no `deadnix/unused-lambda-argument` and no `deadnix/unused-lambda-pattern` finding, and no unexpected violation of any kind.
- A new unused lambda binding in any of those files fails the gate, because nothing waives it any more.
- The Nix evaluation and the generated agent outputs are unchanged: `nix flake check` and `bun run test:nix` give the same result as before, every touched layer or agent flake evaluates, and the touched modules produce the same outputs.

## Out of scope

- The 84 `nixfmt/nixfmt` waivers and any formatting change.
- The five findings on open MR !145: `gitlab-ci/no_heredocs` and `gitlab-ci/shellcheck` on `.gitlab-ci.yml`, `deadnix/unused-let-binding` on `modules/agent/options.nix`, and the two unused Cargo crates. If !145 removes those lines first, the line numbers in this plan shift; match entries by policy and subject, never by line number.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`. The comments in the spec's Further notes about the local protector binary stay as written.
- Any change to evaluated outputs, generated agent files, or CI behaviour. No expression, default or comment changes; only dead names leave the lambda patterns, plus `...` where a closed pattern must keep accepting its callers.
- Replacing a pattern with `_` or dropping `...`. A pattern that loses its only binding becomes `{ ... }:`, never `_`.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | Unused lambda arguments leave, and their two waivers go | — | Both unused scope arguments are gone from their headers, their two expect entries are deleted, and the gate reports no `deadnix/unused-lambda-argument` finding |
| 2 | Unused lambda patterns leave, and their 106 waivers go | 1 | Every flagged pattern names only bindings its body reads, patterns that lost their only binding are `{ ... }:`, closed patterns that lost a binding gained `...`, the 106 pattern entries are deleted, and the gate reports no `deadnix/unused-lambda-pattern` finding |

Task 1 is a walking skeleton: the smallest change that proves the gate, the expect edit and the Nix checks move together, on two files a reviewer can read in one sitting.

## Risks that shape the split

- **One file appears in both tasks.** `modules/agent/workspace.nix` has an `unused-lambda-argument` entry at line 4 (module header `pkgs`) and an `unused-lambda-pattern` entry at line 108 (`name` in `catalogAgents`). Task 1 edits line 1 of that file, which shifts every line below it, and both tasks delete adjacent lines from `.protector/expect.nix`. Ordering task 2 after task 1 lets the second task start from the file as task 1 left it and run one clean gate check over the remaining 106. That is why task 2 is blocked by task 1 even though the two policy families are otherwise independent.
- **A closed pattern cannot simply lose a binding.** Flake `outputs` functions and module functions receive an attrset, and a pattern without `...` rejects keys it does not name. Deleting an unused binding from `{ self, nixpkgs }:`, or from a module header like `{ agent, skills, hooks, models }:`, makes the call fail with "function 'outputs' called with unexpected argument 'self'". Task 2 adds `...` to any pattern that loses a binding and has none, keeps an existing `...`, and never drops it. Task 1's workspace header already ends in `...`; its chromium argument is positional and the accepted unused form is `_`, not a pattern replacement.
- **64 of the 108 files also carry an `nixfmt/nixfmt` waiver, and each waiver pins a digest of the content it waives.** Editing the file can make that nixfmt entry report as stale. Neither task may format the file or delete the nixfmt entry. If the gate reports a stale nixfmt entry on a file the task edited, the task refreshes only that entry's digest (same policy and subject, no new entry) and lists every refreshed entry in the MR. If the pinned protector offers no way to refresh a single digest without rewriting the list, stop and report the gate trace instead of hand-editing digests or formatting the file.
- **Line numbers in the spec are pointers, not identifiers.** MR !145 sits next to this range. Both tasks identify expect entries by policy and subject, so a shift from either MR landing first costs nothing.
- **The gate must stay green between tasks.** Task 1 deletes only entries whose finding it also fixes; the pattern waivers for the 106 files stay until task 2. Task 1 must not touch another file's pattern, and task 2 must not touch the argument entries. Task 1 absorbs this risk by running the full gate before it lands.
- **The local toolchain cannot prove the gate or all the flakes.** The checkout's protector `0.1.0` rejects `.protector/stack.nix`'s `backends.gitlab-ci.dependsOn` field, the session sandbox has no `nix` on `PATH`, and no CI job runs `bun run test:nix` today; the MR pipeline's `protector:check` job and the default-branch pipeline are the authority for the gate, and the Nix evaluation proof is a command the developer runs where nix is available. The root `nix flake check` reads each agent and layer's `default.nix` through the workspace, not its `flake.nix`, so a broken `outputs` header in a touched layer or agent flake can slip past root checks. Task 2 evaluates every touched layer and agent flake directly and records the output on the MR.

## Acceptance criteria

- Given `.protector/expect.nix` on main before the epic and after task 2, when a reviewer compares them, the 108 entries with policy `deadnix/unused-lambda-argument` or `deadnix/unused-lambda-pattern` are gone, and the 87 remaining entries keep their policy and subject. Only a digest on a file a task edited may differ, and the MR names each one.
- When CI runs the protector gate on the main branch after each task lands, it reports no `deadnix/unused-lambda-argument` and no `deadnix/unused-lambda-pattern` finding and no unexpected violation of any other policy.
- Given a file that task 1 or task 2 touched, when a reader opens its flake or module header, no binding in the pattern is one the body does not read. Every pattern that had `...` still has it, a closed pattern that lost a binding gained `...` and still evaluates, and no pattern became `_`.
- Given the chromium overlay and the workspace module after task 1, when someone evaluates that layer and that module, the outputs are the same as before the change.
- Given the full tree after task 2, when the Nix evaluation checks run and CI runs the existing Rust and Bun test jobs, every result matches the run before the epic, and every touched layer and agent flake evaluates.
- Given a new file with an unread lambda binding added after the epic, when the gate runs, the finding is reported instead of being waived.

## Proof

- The `protector:check` job on each task's MR pipeline, and on the main pipeline after it merges, with its trace showing zero unexpected violations and no `deadnix/unused-lambda-*` entry. The local protector `0.1.0` cannot read the stack, so its output is not proof and `.protector/stack.nix` is not edited to make it run.
- `git diff origin/main -- .protector/expect.nix` for each task: deletions match the deadnix entries for the files the task changed; no addition and no deadnix re-pin. Any refreshed `nixfmt/nixfmt` digest appears in the list the MR calls out.
- `git diff` of the Nix files in each task: each hunk removes a dead name from a lambda pattern, adds `...` to a pattern that lost a binding and had none, or makes the two argument fixes in task 1, and nothing else. A search across the touched files for `deadnix: ignore` comments and for patterns replaced with `_` shows neither was introduced.
- `bun run test:nix` output from a checkout with nix (which runs `nix flake check -L` and builds the devops agent), compared with the same run on main before the epic, pasted into the MR. Each touched layer and agent flake is evaluated directly (for example `nix flake show --no-write-lock-file <flake dir>` or a `nix eval` of its outputs), because the root flake check does not read their `flake.nix`.
- The CI `test` job results for each task match the last main pipeline before the epic; no Rust or Bun source changes.

## Open decisions

None. The spec settled the two-task shape, the refactor rule, and the out-of-scope list.

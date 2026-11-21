---
mr_iid: 102
---
# A publish module per reason to change

## Problem Statement

[`rig-cli/src/registry/publish.rs`](../../../rig-cli/src/registry/publish.rs) is
2814 lines, 733 of them tests, and it carries four unrelated reasons to change
behind `// ---` banners: publish argument and tag parsing, repo catalog and card
writing, binary-cache sizes and upload, and layer-flake archiving. It changed 30
times in three months, so every publish review opens the whole file — a tag-rule
change arrives in the same diff as the section that shells out to `tar` and
`nix`.

The layer-source section is where that costs most. Choosing a layer's source (a
sibling workspace directory, a locked flake input, or a synthesized skill-only
flake), validating it, and archiving it deterministically for the cache are
about 540 lines with no direct test. They are proved only through `push_layer`'s
three rejection cases, so someone changing the archive cannot see what it
promises, and a regression in its determinism or staging cleanup surfaces as a
republish that churns the cache instead of as a failing test. The cache-sync
block has the metadata-overwrite rule tested and the upload path untested.

The banners are the only signal that line ~900 and line ~1700 are different
programs, which is how duplicate helpers take root here: `avatar_file` exists
both in this file and in `card_build.rs` today.

## Solution

`registry/publish` becomes a directory where each reason to change has a file:
the command-facing surface plus orchestration, the layer source and its archive,
the binary-cache sync, card/catalog writing, and `repo remove`. Nothing moves
address — code outside imports exactly the names it imports today. The
layer-source block and the cache upload gain direct tests for the decisions they
make, so a later change has evidence that names the block instead of a rejection
case three layers up.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one mechanical split with no behavior change, one crate, one
  reviewable change; the sequencing lives in the task's commits, not in extra
  MRs.

## User Stories

1. As a maintainer changing how a layer's source is chosen or archived, I want
   that code in its own file with its tests beside it, so I can read what it
   promises before I change it.
2. As a reviewer of a publish change, I want the diff to open only the concern
   that changed, so a tag rule does not arrive wrapped in a nix fetch and an S3
   upload.
3. As the person fixing a cache or archive bug, I want a test that fails when
   that block's behavior changes, so `push_layer`'s rejection cases are not the
   only evidence.
4. As someone adding a publish helper, I want one obvious home per concern, so I
   do not copy a helper that already lives in another section.

## Implementation Decisions

- **Directory module, same import address.** `publish` keeps what the CLI calls:
  publish argument and tag parsing/formatting, `publish_image` / `publish_all` /
  bulk selection, card and repo-catalog writing, and `repo remove`. Two child
  modules take the two blocks that are today banners: layer source (find a
  workspace directory or locked input, synthesize a skill-only flake, validate
  it, archive it, own the publish staging) and cache sync (closure walk,
  incremental sizes, upload with the overwrite rule).
- **No behavior change.** Error text stays byte-identical (the tests assert
  exact strings), and tag normalization, card fields, CLI flags and the archive's
  determinism are unchanged: system `tar` with sorted names and zeroed
  mtime/owner, then store-path hashing.
- **Surface stays the same, not larger.** The parent re-exports what outside code
  already imports. Names used only inside a child stop being reachable through
  the parent, so the split does not widen the module's public surface as a side
  effect.
- **One staging owner.** The staging helpers used by both the archive and the
  synthesized source move with the archive; `push_layer` imports them from there
  rather than keeping a copy.
- **Tests travel with their block.** The single test module becomes one per
  module. Test fixtures are built where they are needed, not exported across the
  crate.

## Testing Decisions

- Tests stay unit tests in the same crate, beside the code they describe. No new
  integration harness.
- The three decisions this split must protect: which source a layer resolves to
  (workspace dir, locked input, synthesized flake), the archive being stable for
  the same tree (same hash twice, staging removed either way), and the upload
  rule (`.narinfo` and `nix-cache-info` rewritten, an existing NAR skipped).
  These characterize today's behavior, not intent.
- Prefer the seam the code already has: module functions, temp directories, and
  the S3 client and catalog fetch passed in today. If the upload path cannot be
  observed without a new trait, that is a question for the task, not a new
  abstraction in this spec.
- The existing 27 tests keep passing; only their module paths change, and
  `push_layer`'s rejection cases stay exactly as they are.

## Out of Scope

- Behavior, message, tag-rule, card-field or flag changes.
- Rewriting the content of the blocks: orchestration, card writing and
  `repo remove` are not restructured, and `repo remove` does not get its own
  module until a second caller wants one.
- Any new crate, package, dependency, or test-only trait layer.
- Deduplicating the `avatar_file` copies; [!101](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/101)
  owns the tidy in this area.
- `runtime-rs`, `rig-core` and the registry client.
- Changing how a layer's source is decided or when a synthesized flake is
  allowed.

## Further Notes

- Prior art in this repository: the runtime web module was split into a directory
  with page/script modules, and shared chrome moved to `rig_core`. The lesson
  both times: move with addresses unchanged, one block per change, tests beside
  the code.
- Rejected: one MR per extraction step (directory move, then characterization
  tests, then each block). That only helps while another publish change is open,
  and step 1's value is a rebase nobody is waiting on; a single task with ordered
  commits gives the same readable sequence for one agent round trip. If you want
  the stepped shape, say so before the task starts.
- The direct tidy of this file is !101 and lands separately. This split does not
  depend on it beyond the duplicate avatar helper.

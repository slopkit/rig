# Janitor: the dead-code allow is gone

Direct lane, `kit::refactor`. Commit `2bcead7` (`refactor: janitor-dead-code-allow`)
reached `main` through `e4bd871`, the merge of
[!72](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/72). This note
was first written on `691d6c6`, believing the change was a direct push; it names
the MR now.

## What the refactor did

`#![allow(dead_code)]` sat at the top of `rig-cli/src/main.rs` and hid unused
items across the whole binary. It is deleted, and everything it had been covering
was deleted in the same commit:

- `acp::editor::connect_link`: the CLI never wrote a `rig://acp?…` link, the
  runtime page builds it. The round-trip test now starts from a literal link, so
  `parse_connect_link` stays covered without a writer that never ran.
- `acp::sync::NoSync`, an empty `SyncControl` that nothing constructed.
- `inspect::TargetSource` and the `InspectTarget::source` field it fed. The same
  struct already carries `pulled`, which answers the same question; the test now
  asserts on that.
- `card_build::is_repo_hosted_avatar`, `card_build::retarget_card` and their two
  tests. That was the old mirror-to-`@latest` path, dead since a requested tag
  became authoritative.
- `PublishAllArgs::system`, a getter with no caller.
- `RuntimeSource` and `RuntimeLauncher::source`, the enum naming where the
  background runtime binary came from. No reader.
- `CertPaths::dir`, redundant with the directory the caller already holds.

`Output::verbose` is the one survivor. The flag keeps its home, with a
field-local `#[allow(dead_code)]` and a doc comment saying nothing reads it yet,
so `rig -v` prints what a plain run prints.

## Verify

- `git show 2bcead7` is the whole diff: 9 files, 13 insertions, 223 deletions.
- Searching `rig-cli/` and `runtime-rs/` for each removed name finds no call
  site in either revision.
- No CLI flag, HTTP route, card field, or on-disk layout moves.
  `VERSION` went 0.4.210 to 0.4.211 because the default-branch pipeline bumps on
  any code push, not because the API contract changed.

## Docs inventory

No new document, and no acceptance surface changes. The one thing that did turn
wrong was three finished phase plans describing the deleted items as present;
they are corrected below.

- `AGENTS.md` already says a requested tag is authoritative and never mirrored to
  `@latest`. Deleting the dead `retarget_card` makes the code agree with that
  line instead of changing it. No `AGENTS.md` edit. No agent instruction file was
  touched either: `AGENTS.md`, `CLAUDE.md`, `.cursor/rules`,
  `.github/copilot-instructions.md` and `.slopkit/agents` are unchanged.
- `docs/superpowers/specs/2026-10-31-editor-acp-proxy-design.md` says the
  runtime page renders the connect link and `rig acp --link` redeems it. That is
  still what the CLI does. Only a CLI-side writer that was never called is gone,
  so the spec stays accurate.
- `docs/adr/` and the specs say nothing about the launcher's provenance enum
  or about `rig -v`, so there was nothing to fix there.
- `CHANGELOG.md` records user-visible changes. A user sees nothing different
  here, so it gets no entry.

## Open

`rig -v` is accepted and does nothing. That fact now sits where the field is
declared. Making it print more is a feature with its own MR.

## Plans corrected in the same pass

Three phase plans under `docs/superpowers/plans/` were written before this
cleanup and still described the removed items as present. The Phase 2 and Phase 5
plans carry the same one-line “`#![allow(dead_code)]` stays” statement; it is a
phase-progress marker, not an API claim, so it was left alone.

- `2026-10-02-rust-rig-cli-phase-0-scaffold.md` showed `#![allow(dead_code)]`
  in its sample `main.rs`.
- `2026-10-02-rust-rig-cli-phase-1-runtime.md` listed `RuntimeSource` and the
  `RuntimeLauncher::source` field, `CertPaths.dir`, and asserted on
  `launcher.source` in three tests.
- `2026-10-02-rust-rig-cli-phase-4-build-publish.md` said `retarget_card`
  survives as an unused helper.

All three now match the shipped code; the Phase 1 and Phase 4 plans also say in
passing that the allow was removed later and point at this note. The Phase 0
plan just drops the line, since its sample is a scaffold snapshot. The plans are
the working record of finished phases, so the edits are corrections rather than
history rewrites.

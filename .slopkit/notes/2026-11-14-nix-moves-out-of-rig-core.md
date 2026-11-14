# Doc pass: nix moves out of `rig-core` into `rig-nix`

Documenter pass over `3aa3512` (`chore(release): 0.4.231 [skip ci]`). The release
commit was pushed straight to `main` with no source MR in this session, so the
pass opened as a commit comment; the merge note was then landed on the default
branch as `e3cf5a7` (`docs: note the rig-nix move and repair the stale narinfo
paths`) rather than kept as a commit-comment-only artifact.
The release commit itself touches only `VERSION`, `package.json` and
`client/package.json`. What it carries is the code landed just before it:
`5ebf7c2` (`core: move nix invocation into the rig-nix crate`), merged as
[!87](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/87), the first
task of epic [!86](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/84).

## What the code change did

`runtime-rs/crates/rig-nix` is a new workspace member. It holds `bin`, `build`,
`cache`, `eval`, `narinfo`, `prefetch`, `process`, `source`, `system`, `tls` and
its own `Error`, and it depends on no rig crate (serde, serde_json, regex, rnix,
rowan only). `rig-core` keeps the single `From<rig_nix::Error> for RigError` in
`core/error.rs`; `rig_nix::tls` now owns the PEM fragments `rig-core`'s rustls
roots are built from. `rig-core/src/nix/` and the CLI's `rig-cli/src/nix/mod.rs`
re-export are gone, and `rig-core`, `rig-runtime-core` and the CLI name the crate.
No command line, failure string, route, card field or on-disk layout moved.

## Docs inventory

Nothing to write outside this note.

- `AGENTS.md` is an agent instruction file and was not touched. It speaks about
  nix as a source of truth, as a runtime backend, and as the thing the CLI must
  not reimplement in TypeScript; it never names a Rust crate or module for
  invoking nix. Its "One eval path" rule still points at `rig.src/lib/nix-eval.ts`
  and the flake outputs, which this change left alone.
- `docs/adr/` has no ADR about crate layout — the three accepted ADRs are flake
  architecture, root devenv, and the editor ACP proxy. A move inside the Rust
  workspace with unchanged behaviour does not warrant a fourth.
- `docs/superpowers/plans/2026-10-03-rust-runtime-rewrite.md` lists the crates it
  was written to create (`rig-core`, `rig-runtime-core`, `rig-runtime`). It reads
  as a record of that rewrite; `rig-nix` is a later split of what `rig-core` held
  then, and rewriting the plan to match today's tree would lose the record.
- `docs/superpowers/plans/2026-10-02-rust-rig-cli-phase-*` describe creating
  `rig-cli/src/nix/*`. Those files did not survive the earlier move into
  `rig-core`, and they are build records, not current layout guides.
- The one live document the change invalidated was
  [`2026-11-13-one-narinfo-and-one-cwd.md`](./2026-11-13-one-narinfo-and-one-cwd.md),
  which still named `rig-core/src/nix/narinfo.rs` and
  `rig-core/src/nix/cache.rs` as the homes of the narinfo helpers. Its claims
  about the format, the scan test and the cwd helper stay true; only the paths
  were stale. That note is patched in the same pass.
- Every other older mention is inside `.slopkit/specs/` (the
  `janitor-nix-invocation` spec that proposed the crate, plus
  `runtime-privilege` and `janitor-error-kind`) and `.slopkit/plans/`. Those are
  the inputs and the plan the task was built from, so they keep their own
  wording and their own paths; rewriting them would erase what was approved.
  `docs/superpowers/specs/2026-09-02-nix-binary-cache-images-design.md` links
  `rig-core/src/nix/cache.rs`, which is now `rig-nix/src/cache.rs`; it is a
  history doc under `docs/superpowers/`, and the behaviour it describes in that
  section did not move.
- `CHANGELOG.md` gets no entry: no user-visible change, and `VERSION` moved
  because the default-branch pipeline bumps on any code push.

## Where the contract lives now

`runtime-rs/crates/rig-nix/src/lib.rs` carries the crate contract in its own doc
comment: the crate owns the subprocess, the one command line and the failure
detail rule, `source` is the only reader of Nix source text, `narinfo` owns the
binary-cache format, and `tls` collects the PEM fragments that point a nix child
at rig's certificates. `Cargo.toml` states the one-way rule. That is the
reference the change needed, and it sits next to the code it governs.

## Verify

- `git show --stat 3aa3512`: three manifest files, `VERSION` 0.4.230 → 0.4.231.
- `git diff --stat 0d7e094 fef5963`: `runtime-rs/crates/rig-nix/` added,
  `rig-core/src/nix/` and `rig-cli/src/nix/mod.rs` removed, callers rewritten to
  `rig_nix::…`.
- `grep -rn "rig-core/src/nix" docs/` returns two files, not one: the 2026-09-02
  design record (its link target on line 64) and
  `docs/superpowers/specs/2026-10-02-rust-rig-cli-design.md`, where section 13
  added by `2f01ce2` quotes the old paths to say what moved and names them again
  under "Stale references, left as written".
- `grep -rn "rig-core/src/nix" .slopkit/notes/` returns this note and the patched
  [`2026-11-13-one-narinfo-and-one-cwd.md`](./2026-11-13-one-narinfo-and-one-cwd.md),
  whose line 29 keeps the old creation path on purpose — it records where the
  module was born; the sentence after it carries the new path.
- Still naming the old path outside those two: `.slopkit/plans/` (the epic and
  task plans that specify the move) and `.slopkit/specs/runtime-privilege` and
  `janitor-error-kind`, kept as approved inputs for the reasons above.

# Janitor: one owner for the narinfo format and the CLI's cwd

Direct lane, `kit::refactor`. Commit `936a8dc` (`refactor: one-narinfo-and-one-cwd`)
reached `main` through `855992c`, the merge of
[!80](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/80)
("refactor: one owner for the narinfo format and the CLI's working directory").
This note was written after the fact on `3bbeefd` (`chore(release): 0.4.225
[skip ci]`); there was no source MR in this session, so the merge carried no
description of its own.

## What the refactor moved

Two things that had to stay identical were maintained as copies.

**The narinfo format.** `rig publish` wrote `<hash>.narinfo` files and read them
back for card sizes (`rig-cli/src/registry/publish.rs`), while the cache
decided whether a store path was already local by reading the same files
(`runtime-rs/crates/rig-nix/src/cache.rs`). Each side owned a hash helper
and a field reader, so a rename of `URL:` or `FileSize:`, or a change to the
32-character key derivation, could land in one and not the other. The symptom
would be quiet: a pull that re-copies a path it already has, or a card whose
`sizeBytes` is wrong.

Both now call a new `narinfo.rs`: `store_path_hash`, `narinfo_value`,
`parse_narinfo` and the `NarinfoEntry` struct, with the two hash and parse tests
that used to sit on the writer. `rig-cli` derives its size path from
`parse_narinfo`, and the cache uses it to decide what is already local.

That module was created at `rig-core/src/nix/narinfo.rs` and re-exported by the
CLI's `nix/mod.rs`. The `rig-nix` crate moved the whole nix tree, so both paths
now read `runtime-rs/crates/rig-nix/src/narinfo.rs`: no re-export, and every
caller names `rig_nix::narinfo` (see
[`2026-11-14-nix-moves-out-of-rig-core.md`](./2026-11-14-nix-moves-out-of-rig-core.md)).
The format, the tests and the cwd helper below are unchanged by that move.

**The CLI's working directory.** Seventeen call sites spelled out
`std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))`, and seven of
them immediately fed it to `resolve_root`. `core/root.rs` now owns `cwd()` and
`workspace_root()`; `dispatch.rs`, `commands/catalog.rs`, `commands/session.rs`
and `runtime/supervisor.rs` call them. The `init` path in `dispatch.rs` still
resolves the root explicitly because it needs the cwd as a separate value too.

## Verify

- `git show 936a8dc --stat`: 10 files, 152 insertions, 80 deletions. No other
  commit in `438a899..3bbeefd` touches those files.
- Searching `rig-cli/` and `runtime-rs/` for `narinfo_value`,
  `store_path_hash` and `parse_narinfo` finds only the new module and its two
  callers. Searching for `current_dir()` finds three sites that are
  deliberately not this helper: `rig-core/src/session/secrets.rs:147` (looks
  for `.env` relative to cwd, not a workspace root) and
  `rig-runtime/src/main.rs:75` (the runtime binary, not the CLI).
- No CLI flag, HTTP route, card field, on-disk layout or cache file name moves.
  `VERSION` went 0.4.224 to 0.4.225 because the default-branch pipeline bumps on
  any code push, not because a contract changed.

## Docs inventory

Nothing to write.

- The new module carries its contract in its own doc comment: the 32-character
  key, the `StorePath:` / `FileSize:` / `References:` / `URL:` spelling, and
  which two programs depend on it. That is the reference the change needed, and
  it lives next to the code.
- `AGENTS.md` says "Nix is the source of truth" and describes the binary cache
  and its narinfo walk, but it never names a helper or a file for either the
  format or the cwd. Its "Thin CLI" rule — orchestrate in TypeScript, do not
  reimplement composition — is unaffected: this is a move inside Rust with no
  behaviour change, so no `AGENTS.md` edit. No agent instruction file was
  touched: `AGENTS.md`, `CLAUDE.md`, `.cursor/rules`,
  `.github/copilot-instructions.md` and `.slopkit/agents` are unchanged.
- `docs/superpowers/specs/2026-09-02-nix-binary-cache-images-design.md` links
  `rig-cli/src/registry/publish.rs` for the upload-overwrite behaviour. That
  code still lives there; only the narinfo parsing behind the size path moved,
  and the spec never names the parser. No spec edit.
- `docs/superpowers/plans/2026-10-02-rust-rig-cli-phase-2-read-and-sessions.md`
  and `…-phase-4-build-publish.md` describe `resolve_root` and the publish
  staging as they were built. Both still exist and still work as described;
  `workspace_root` is a wrapper on top, not a replacement, so the plans stay
  accurate as build records.
- `CHANGELOG.md` records user-visible changes. A user sees nothing different,
  so it gets no entry.

## Open

Nothing. This note is the only artifact of the run.

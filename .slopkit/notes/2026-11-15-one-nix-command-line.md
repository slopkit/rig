# Doc pass: one nix command line

Documenter pass over `bd24678` (`chore(release): 0.4.232 [skip ci]`), pushed
straight to `main` with no source MR. This note travels in the docs MR that
carries the pass.

The release commit touches only `VERSION`, `package.json` and
`client/package.json`. What it carries is the code just before it: `71ab9f1`
(`nix: one command line, and the CA bundle on every spawn`), merged as
[!88](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/88), the second
task of the rig-nix-crate epic. That merge is the subject below.

## What the code change did

Thirteen call sites spelled the experimental-feature sentence in three shapes,
and eleven built their own `Command`, so four inherited the CA bundle rig hands
nix and seven did not. `rig_nix::command`
(`runtime-rs/crates/rig-nix/src/command.rs`) is now the only place a nix command
line is spelled and the only place a nix child is started:

- `prefix(nix)` — the binary, then `--extra-experimental-features nix-command
  --extra-experimental-features flakes` as two flag tokens.
- `local_prefix(nix)` — the same with `nix-command` alone, for the two local-only
  commands (`path-info` against a local store root, `hash path` on a local path).
- `run(argv, cache_dir, cwd)` — the one spawn, and the one place
  `tls::apply_nix_tls` is applied. `configure` builds the child without starting
  it, for a caller that needs to pipe to it.

`tls::apply_nix_tls` grew a `cache_dir` argument and the bundle write is now
memoized per cache directory, so a process holding two directories gets one
bundle each instead of the second silently reading the first. An operator's
non-empty `NIX_SSL_CERT_FILE` still wins, and a bundle that cannot be written
leaves the variables unset rather than stopping the child.

The four one-token argv now carry two tokens; `path-info` and `hash path` keep
the narrower prefix. Every argv is a pure builder a test calls without a
process, and each moved call site has one.

One user-visible fix rides along: publish's locked-input prefetch used to turn
every failure into `.ok()?`, so a certificate failure or a nix that would not
start surfaced as "layer '<name>' source directory is missing; cannot publish a
flake archive". `prefetch_locked_layer_input` now returns `Result<Option<PathBuf>>`
and reports the fetch it attempted, naming the layer, the ref as the lock holds
it, and nix's own output. `Ok(None)` still means "nothing remote to fetch" (no
lock, no node for the layer, a `path` node not on this disk) and falls through to
the eval export as before. `nix copy` into the session store also logs its
failure through `failure_detail` instead of dropping the reason.

## Docs inventory

Two live documents were stale; one is patched in this commit and one is left
alone on purpose.

- `docs/superpowers/specs/2026-10-02-rust-rig-cli-design.md` section 13 ("As
  built: nix invocation is `rig-nix`") said the crate is twelve files and 3,172
  lines, and its module table listed `tls` as owning `apply_nix_tls` with no
  `command` module. It is now thirteen files and 3,635 lines with `command`
  fifth. That section is the live description of the crate's shape, so it gets
  a subsection recording the one-command-line change and a corrected table.
- `.slopkit/plans/tasks/rig-nix-one-command-line/plan.md` is the plan this code
  was built from. It keeps its own counts and its own paths; rewriting it would
  erase what was approved.

Not touched, and why:

- `AGENTS.md` is an agent instruction file and this role does not edit it. Its
  "Nix builds" rules constrain rig to one eval path and forbid reimplementing
  composition in TypeScript; they never name a Rust module for spawning nix, so
  nothing there became false. Its "One eval path" rule still points at
  `rig/src/lib/nix-eval.ts`, which was already stale before this change and is
  still the Rust `runtime-rs/crates/rig-nix/src/eval.rs`.
- `docs/adr/` has no ADR about how nix is invoked. The change keeps behaviour and
  output shape identical apart from the improved publish error, and does not
  warrant one.
- `docs/superpowers/plans/2026-10-02-rust-rig-cli-phase-4-build-publish.md`
  spells the old one-token `"nix-command flakes"` sentences. It is a build
  record of what that phase planned, not a guide to the current argv.
- `.slopkit/specs/janitor-nix-invocation/SPEC.md` and
  `.slopkit/plans/epics/rig-nix-crate/plan.md` count the old shapes on purpose —
  they are the input the task was written against.
- `docs/superpowers/research/2026-10-09-rust-nightly-toolchain-pin.md` shows a
  one-token sentence in a benchmark command a human runs by hand. It is a
  measurement record, not rig's argv.
- The four hand-run build scripts (`scripts/build-rig-darwin.sh`,
  `scripts/build-rig-musl.sh`, `scripts/build-runtime-musl.sh`,
  `scripts/measure-rust-toolchains.sh`) spell their own one-token
  `"nix-command flakes"` sentence in a `nix shell` line. They are operator
  commands, not rig's argv, so the spec narrows its claim to Rust code rather
  than rewriting them.
- `CHANGELOG.md` does get an entry: the publish failure text changed when a
  locked input cannot be fetched, which an operator can see.

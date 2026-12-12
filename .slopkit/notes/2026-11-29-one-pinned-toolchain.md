# One pinned Rust toolchain for the release builds

The three release scripts (`build-rig-musl.sh`, `build-runtime-musl.sh`,
`build-rig-darwin.sh`) each carried the same `nix shell --impure --expr`
block: the rust-overlay and nixpkgs revs, `rust-bin.stable."1.99.1"`, and the
target override. A release bump meant editing three copies, and the drift guard
had to list all three to notice one left behind.

## The move

`scripts/lib/rust-toolchain.sh` holds `rust_shell`, which takes the target list
and extra packages and execs the same `nix shell` expression. Each release
script sources it and calls `rust_shell` with its own targets and cross
linkers. The expression is the old one; only the target list and extra packages
vary, and those were already per-script.

`scripts/check-rust-toolchain.sh` keeps its six pinned places and adds the
reverse check: each release script must source the shared file and must not
carry `rust-bin` or `builtins.getFlake` of its own. That catches the failure
the old three-entry list caught — a script that stops reading the shared pin —
without listing three more copies in the place list.

`rig-cli/tests/scripts_syntax.rs` now runs `bash -n` on the shared file and the
three scripts, so a quoting mistake in it fails an MR job rather than a
default-branch release build.

## Behavior deltas

None. The rendered argv is unchanged: same `nix` flags, same `--impure --expr`
expression, same `-c` command. Comments in `rust-toolchain.toml`,
`devenv.nix` and `layers/rust/default.nix` now name
`scripts/lib/rust-toolchain.sh` instead of the three scripts, which no longer
hold a pin.

## Checks (project dev shell)

| Check | Result |
|---|---|
| `bash -n` on the shared file, the guard and the three scripts | pass |
| `bash scripts/check-rust-toolchain.sh` | OK, 6 places at `1.99.1`, both revs |
| shared file moved to `1.99.2` | FAIL, as before |
| release script no longer sources the shared file | FAIL (new check) |
| release script appends its own `rust-bin` pin | FAIL (new check) |

No nix on this runner, so the expression was rendered by the reviewer's stub,
not evaluated; `build-linux-*` and `build-cli-darwin-*` remain default-branch
jobs. `cargo test --test scripts_syntax` was not run here — the dev-shell build
outlasted the session budget — but the six paths it lists pass `bash -n`, which
is all the test asserts, and CI runs it on the MR.

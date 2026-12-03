# One digest, one PATH search, one `name@tag` test

Three primitives were copied instead of shared. Each copy is a place a future
change has to be made twice, and two of the copies had already been written to a
different shape from the original.

## The copies

**HMAC-SHA256, three times.** `rig-core/src/registry/s3.rs` signed the S3
canonical request, `rig-runtime-core/src/secret_guard.rs` derived its fakes from
it, and `rig-runtime-core/src/triggers/auth.rs` verified webhook signatures. The
last one also spelled the hex itself (`bytes.iter().map(|b| format!("{b:02x}"))`)
while the first used `hex::encode`, and each carried its own
`type HmacSha256 = Hmac<Sha256>` and its own `expect` message. Two crates paid
for `hmac` and `sha2` to hold one four-line function apiece.

**A `PATH` search, four times.** `which` in `rig-cli/src/acp/editor.rs` and
`rig-cli/src/runtime/supervisor.rs` answered "is there such a binary", `which` in
`rig-runtime-core/src/bwrap.rs` answered "which one and where", and
`which_on_path` in `rig-nix/src/bin.rs` answered "which one". All four walk
`PATH` in order and take the first `is_file` hit; none checked the executable
bit, and nothing said whether that was deliberate.

**The `name@tag` test, twice.** `rig-core/src/core/image_ref.rs` has
`is_session_image_ref`, which is `is_image_repo_ref` or a `SEG@SEG` match.
`rig-cli/src/cli/commands/inspect.rs` rebuilt the second half as its own
`Regex` in a `OnceLock`, with the character class `[A-Za-z0-9._-]+` written out
instead of `SEG`. The grammar `rig inspect` accepts and the grammar `rig pull`
accepts were two definitions that had to be edited together and were not.

## The moves

1. **`rig_core::core::digest`** holds `sha256_hex`, `hmac_sha256` and
   `hmac_sha256_hex`. The S3 client, the secret guard and the webhook verifier
   call them; the three local copies and both local `HmacSha256` aliases are
   gone, and `rig-runtime-core` no longer depends on `hmac` or `sha2`. Its
   `Cargo.lock` entries go with them. The hex form of a signature now has one
   definition, so the verifier and the signer cannot spell it differently.
2. **`rig_nix::bin::which_on_path`** becomes public and answers all four
   questions; the three `which` copies are deleted. `rig-nix`'s own crate doc
   already says it owns "which binary", so the walk belongs beside the resolver
   that asks it for `nix`.
3. **`rig inspect`** asks `rig_core::core::image_ref::is_session_image_ref`
   instead of matching its own regex. The predicate keeps its CLI name
   (`is_pulled_inspect_ref`) because that name says what the call site is
   deciding, not what the grammar is.

New unit tests pin the shared digest against the empty-payload SHA-256 and the
standard HMAC fox vector, so the one implementation is verified as standard
HMAC-SHA256 and not merely self-consistent. `rig-core` goes from 159 to 161
tests.

## Behavior deltas

None. Every moved function has the same body it had: the S3 signing key chain
computes the same bytes (its AWS SigV4 vector test still passes unchanged), the
webhook verifier compares the same `prefix + lowercase hex` string in constant
time, the secret-guard keystream is the same bytes, and each `PATH` question
still answers the first existing file. `rig inspect`'s `name@tag` grammar is the
same character class, `rig-core`'s copy having been written from it.

## Checks (project dev shell, before and after)

`devenv --secretspec-provider dotenv shell -- <command>`, `CARGO_TARGET_DIR`
outside the checkout, dummy `AWS_*` for secretspec:

| Check | Before | After |
|---|---|---|
| `cargo fmt --all -- --check` (rig-cli) | pass | pass |
| `cargo clippy --manifest-path rig-cli/Cargo.toml --all-targets -D warnings` | pass | pass |
| `cargo fmt --all -- --check` (runtime-rs) | pass | pass |
| `cargo clippy --manifest-path runtime-rs/Cargo.toml --all-targets -D warnings` | pass | pass |
| `cargo test --manifest-path rig-cli/Cargo.toml` | pass | pass |
| `cargo test --manifest-path runtime-rs/Cargo.toml` | 130 pass, 1 fail | 130 pass, 1 fail |
| `bun test client/tests` | 13 pass | 13 pass |

`rig-core` 159 → 161 tests (the two new digest tests), `rig-nix` 89, unchanged
elsewhere. The one failure is the same test before and after,
`acp_transport::tests::session_new_maps_cwd_to_the_guest_workdir`: it builds a
workdir under `$HOME`, and in a session root `$HOME` is `/home/agent`, which the
sandbox refuses as a guest workdir. It is green in CI. Not a regression and not
touched here.

`test:nix` not run: no Nix code in the diff.

## Left alone

- `env_first` in `rig-nix/src/tls.rs` is a byte-for-byte copy of
  `rig_core::core::env::env_first`, but `rig-nix` sits below `rig-core` in the
  dependency graph, so folding it means moving the helper down and re-exporting
  — a direction change, not a tidy. `rig-cli`'s copy in `nuke.rs` takes an
  injected lookup (its test seam), so it is a different function.
- `store_basename` in `rig-nix/src/cache.rs` and `rig-runtime-core/src/sessions.rs`,
  and `has_http_scheme` in `rig-core`'s `pull.rs` and `s3.rs`, are still two
  copies each. All three are four-line string trims with no third caller yet.
- `publish.rs` re-resolves a layer registry the way `pull_layer` does, but the
  messages differ on purpose and a test pins publish's ("registry 'local' has no
  layers.baseUrl" without pull's "(nix/oci pull not implemented in this slice)"
  suffix). Unifying them is a wording change and belongs with !102, which is
  already restructuring that file.
- `session_files::walk`, `session_git::walk_files` and `rig_nix::build::walk_files`
  look alike and are not: one skips symlinks, one follows them, one collects
  relative paths for a build output. Which files the browser lists is a
  user-visible answer, so folding them is a change, not a tidy.

# Janitor: one WebSocket URL, one catalog refresh, one credential key list

Survey: 2026-11-24, on `main` at `f51e352` (the merge of
[!101](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/101)). Direct
lane, `kit::refactor`, no behavior deltas.

## What was wrong

**The authenticated WebSocket URL was spelled twice, in one file.**
`rig-cli/src/runtime/attach.rs` had `ws_url` (attach, shell) and
`authenticated_ws_url` (attach, shell, exec, from `connect_ws_path`) with the
same 24-line body: rewrite `https`→`wss` / `http`→`ws`, force a leading `/`,
append the endpoint token through a form-urlencoded serializer. `ws_url` then
appended `&raw_secrets=1`. Adding a second credential key, a path prefix, or a
different scheme rule meant editing both copies, and only one of them had a
test.

**`CatalogCache` carried two copies of the refresh loop.**
`refresh_at` (sync) and `refresh_at_async` (axum handlers) each resolved the
fresh entries, built one shared client, fanned a client-build failure out to
every stale repo, and stored each fetch's rows. They differed in one line: the
call that fetched. Each copy had its own test, so the suite stayed green if the
two drifted — a different TTL reading, or a failure stored by one and not the
other, would have passed both.

**The query-credential key list was written three ways.** `main.rs`'s
`query_credential` scanned a raw query for `access_token`/`token`;
`acp_transport.rs`'s `ws_scope` scanned the same string with the same two keys
in a loop of its own; `ws.rs` read the same two keys out of axum's decoded
`HashMap`. A third key, or a rename, was three edits with nothing checking that
they agreed.

## What changed

- `attach.rs`: `ws_url` asks `authenticated_ws_url` and appends the shell's
  `raw_secrets` flag. The scheme rewrite, path join, and token live in one
  function.
- `catalog.rs`: `refresh_at` blocks on `refresh_at_async`, which is now the only
  implementation. The sync-only helper `load_catalog_with` had no other caller
  and is gone; `load_catalog` keeps its body (client, then `block_on(fetch)`).
- `main.rs`: `CREDENTIAL_QUERY_KEYS` names the two keys once.
  `query_credential` iterates it, `ws.rs::query_token` looks each key up in the
  decoded map, and `acp_transport::ws_scope` asks `query_credential` instead of
  scanning again.

No public API, flag, config key, or output changes. `load_catalog_with` and the
`query_token`/`query_credential` bodies are internal to the workspace
(`publish = false`) and had no caller outside these files.

## Checks

Dev shell: `devenv --secretspec-provider dotenv shell` (a bare `devenv shell`
stops on secretspec, which has no provider configured in this session). Same
commands as the `test` job, `CARGO_TARGET_DIR` outside the checkout.

Before, on `f51e352`:

- `cargo fmt --all -- --check`, both manifests: clean.
- `cargo clippy --all-targets -- -D warnings`, both manifests: clean.
- `cargo test` `rig-core`: 159 pass. `rig-runtime` bin: 128 pass, 1 fail
  (`acp_transport::tests::session_new_maps_cwd_to_the_guest_workdir`).
  `rig-cli` bin: 168 pass.

After, same commands:

- fmt and clippy clean on both manifests.
- `rig-core` 159, `rig-nix` 89, `rig-runtime` 128 + the same one failure,
  `rig-cli` 168 plus every integration binary green.
- `bun test client/tests`: 13 pass.

The one failure is the known environment-dependent test, not this diff: it
builds its project under `$HOME`, and in a rig session root `$HOME` is
`/home/agent`, which `bwrap::guest_workdir_error` refuses by design. Red before
and after, green in CI.

## Findings not shipped

- `GET /transcript/{*path}` still serves any file the runtime process can read.
  The `..` check does not catch a percent-decoded absolute path, so
  `/transcript/%2Ftmp%2Fleak.txt` reads `/tmp/leak.txt`. Reported with a
  reproduction in [!103](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/103)'s
  description on 2026-11-22 and still on `main`. A bug fix, so not this lane.
- The 2026-11-21 note's "next candidate" (the `acp_transport` test above) has no
  answer inside the test: the guest-workdir rule refuses `/tmp` (reserved) and
  everything under `/home/agent` (the agent home), and a session root has no
  third writable path. Making it green needs either a scratch directory the
  sandbox guarantees or a conditional skip. A decision, not a tidy.
- `scripts/build-rig-musl.sh`, `scripts/build-runtime-musl.sh` and
  `scripts/build-rig-darwin.sh` repeat the target `case` table, the cargo cache
  envs, the mbx pick, and the `nix shell --impure --expr` block (pinned revs and
  nightly date included). `scripts/check-rust-toolchain.sh` deliberately checks
  those literals against each other, so folding them into one sourced file
  changes what that guard reads. Worth its own change, with the guard updated in
  the same diff.
- `rig-cli/src/registry/publish.rs` is 2127 lines with four concerns behind
  `// ---` banners; the split is already planned in
  `spec/janitor-publish-split` ([!102](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/102)),
  so this run left it alone.
- `RigError` and `rig_nix::Error` are the same struct twice. Documented and
  forced by the dependency direction; a shared error crate is a design decision.
- Hand-rolled base64 in `acp/relay.rs` (decode) and `session_fs.rs` (encode)
  stays: a `base64` crate swap changes padding/whitespace tolerance on ACP image
  blocks, which is a declared delta nobody has asked for yet.

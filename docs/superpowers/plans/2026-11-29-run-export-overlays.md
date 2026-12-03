# Plan: one-command runs, portable images, session overlays, remote runners

**Status:** Planned
**Date:** 2026-11-29
**Design:** [Run, export, overlays, runners](../specs/2026-11-29-run-export-overlays-design.md)
**ADR:** [Universal addresses and OCI images](../../adr/2026-11-29-universal-address-oci-images-adr.md)
**Release:** 0.5.0, bumped in phase 0. CI's patch bumps continue from there.
**Execution:** in this repo without the Agency skill: no `.slopkit/` files and no kit MRs.

Each phase is one merge request that can ship on its own and leaves `main` releasable.
Phases 1–3 deliver the one-command run. Phases 4–6 are images. Phases 7–8 are overlays.
Phases 9–11 are remote work. Phase 12 is the environment.

## 0. Design, ADR, plan, version

This spec, the ADR, this plan, and roadmap entries. `VERSION`, `package.json` and
`client/package.json` move to `0.5.0`.

## 1. Fix the drift

- Remove every `rig runtime use` mention (`args.rs:153,175`, `endpoint.rs:85-88`,
  `AGENTS.md`).
- Fix `rig new workspace` (`root.rs:40`), the card commands (`card_build.rs:208,212`) and
  the README, which describes the retired Bun CLI.
- `--runtime` resolves saved names on every command (`attach`, `shell`, `layer remove`,
  `agent remove`, `runtime status|gc`) through one `endpoint::resolve_flag`.
- `attach` auto-starts the local runtime like `shell` does.
- Move store paths, cache URLs and supervisor details behind `-v`.

**Tests:** an argument-parsing test per command for a saved runtime name; a snapshot test
of the card's command block.

## 2. Address parser

`rig-core/src/core/address.rs` replaces `image_ref.rs`. It parses the short form and the
canonical form (spec section 2) into one `Address { runner, registry, kind, name, tag,
digest, session, file }`, and formats both forms. Tags use `:`; `@tag` is removed. The
card layout moves to `name/tags/<tag>` and `name/digests/sha256-…` in publish, pull,
`catalog.json` and the HTML pages, and the default repo is republished.

**Tests:** a table-driven parser test covering every example in the spec table, bracket
literals, hostname runners, and the canonical round trip. Errors name the part that
failed to parse.

## 3. `rig run`, `rig logs`, `session prompt`

- `rig run` resolves, then reattaches, resumes or creates (spec section 3).
- In a TTY it attaches. With a prompt or non-TTY stdin it runs headless and streams.
  `--json` prints NDJSON. `-d` detaches. Exit codes `0`, `1`, `130`, `2`.
- A terminal renderer for ACP updates (`rig-cli/src/render/`) is shared by `run`, `logs`
  and `session prompt`. `rig logs -f` follows `/logs/ws`.
- The runtime accepts a local catalog agent named by the CLI: the CLI sends the project
  root, so the runtime no longer builds from its own cwd.
- The local default workdir is a host bind of cwd at the same path. The new
  `--workdir kind:arg` flag replaces the `--workdir-*` flags.
- The runtime API adds `POST /v1/sessions/{id}/prompt`, which streams a turn as NDJSON.
  ACP over the WebSocket remains for editors.
- **Done.** Until phase 12 lands `tty`, a terminal without a prompt gets a line chat. The
  local catalog agent travels as the create body's `workspace`. `rig acp` takes the same
  `--workdir kind:arg`. Hostname, SSH and DID runners exit `2` with a pointer until
  phases 9–10.

**Tests:** CLI integration tests against a stub runtime (create, reattach, resume,
headless exit codes, `--json` shape); a renderer snapshot test.

## 4. Image digests and offline resolution

- Deterministic per-path tar and zstd encoding (`rig-core/src/oci/layer.rs`).
- The manifest, the config blob (the card) and the per-system index; digest computation.
- Cards gain `digest` and `digests`. rigdb gains `images.digest`, keeps a history of
  every digest a tag has pointed to, and gains `sessions.image_digest`, along with the
  home store path.
- The runtime resolves images from the inventory by digest, then by tag, before the
  network. `--pull missing|always|never`.

- **Done.** The config blob is a minimal image config (kind, name, system, root and home
  paths), not the card, so presentation edits keep the digest. `rig publish` encodes the
  closure into `$XDG_CACHE_HOME/rig/oci/` (one blob per store path, reused
  across publishes), stamps `digest` on the card and on `systems[s]`, and writes the card
  under `digests/sha256-<hex>` as well as the tag. A card without a digest is
  republished. rigdb's `image_digests` table keeps every digest with the card it came
  with; the session record carries `imageDigest`. Without `--pull` a digest pin resolves
  locally first and a tag asks the registry first, falling back to the inventory when
  the registry is unreachable.

**Tests:**
- The same store path tars to the same bytes twice, and across machines (a fixed fixture
  in CI).
- A digest is stable across `publish` and `export`.
- A runtime resolves offline once the image is pulled.

## 5. `rig agent export | import`, and running files

- `export` writes an OCI image-layout tar. `import` skips store paths that are already
  valid, unpacks the rest, verifies the NAR hash against the annotation, and registers
  validity with the references.
- `rig run ./x.rig` imports, then runs.
- `--runnable`: a grouped manifest (the nix2container popularity algorithm) plus an OCI
  image config with the harness entrypoint.

- **Done.** Import streams each layer through zstd into a NAR (the encoder's depth-first,
  per-directory sorted order is NAR order, so nothing is unpacked twice), checks it
  against the `narHash` annotation, and `nix copy`s from a `file://` staging cache, the
  same step `rig pull` takes. The encoder now writes names and symlink targets as bytes:
  the tar crate had normalized `.././a` to `../a`, so a layer did not decode to its NAR.
  NAR hashes are normalized to SRI, so Nix and Lix annotate alike. `rig run ./x.rig`
  needs a local runtime until phase 11. Measured: `support` exports in 2.9 s (68 layers,
  39 MB) and imports into an empty store in 5.3 s; a re-export from the imported copy is
  byte-identical; `podman run -i deepwriter:latest` from a `--runnable` file answers ACP
  `initialize`. Docker Engine itself is not yet verified (the dev host's `docker` is
  podman's shim), and the Nix VM check is still to write.

**Tests:**
- Export, then import into an empty store, then run.
- Importing again copies nothing.
- A NAR hash mismatch aborts the import.
- A Nix check: `docker load` or `podman load` of a `--runnable` archive succeeds, and the
  container starts the harness (a VM check in `nix flake check`).

## 6. OCI registry transport

- `rig agent push|pull <oci-ref>`, built on blob existence checks and chunked upload.
- Named registries declare `oci` and/or `cache` in `config.toml`. `rig publish` writes
  every transport the registry declares. Pull prefers OCI.

**Tests:** push and pull against a local `zot` or `distribution` registry in a Nix check.
Pushing a second agent that shares glibc uploads no shared blob.

- **Done (push, pull, run).** `rig agent push <ref> oci://host/repo:tag [--runnable]` and
  `rig pull oci://…` (the `oci://` scheme routes a ref to a registry, so no separate
  `rig agent pull`). The tag is one index: `--runnable` container images first, then the
  rig manifests with `artifactType`, and the card as a blob the index names in
  `org.slopkit.rig.card` plus a referrers-style artifact manifest. The runtime's `nix`
  backend pulls `oci://` refs through the same `pull_oci_and_record`, so
  `rig run oci://…` works, falls back to the inventory when the registry is down, and a
  pin resolves offline. A registry scopes blobs per repository, so "a second agent
  uploads no shared blob" needs a cross-repository mount: push remembers which
  repository holds each blob (`$XDG_CACHE_HOME/rig/oci/registries/<host>.json`) and opens
  the upload with `?mount=…&from=…`, which costs no extra round trip when the registry
  declines. Measured against `distribution` 3.1.2: `support` pushes 71 blobs in 1.5 s; a
  repush sends none; `gawk` into a sibling repository sends 53 and mounts 66; a pull into
  an empty store takes 7.7 s, and the sibling pull then fetches 3 store paths;
  `podman pull` of a `--runnable` tag gets the container image while `rig pull` of the
  same tag gets the rig manifest.
- **Not yet:** named registries with `oci`/`cache` transports in `config.toml` and
  `rig publish` writing both; the Nix check (verified by hand only); a digest-pinned pull
  of a bare manifest carries a minimal card (no compose list), because the card hangs off
  the index.

## 7. Session overlay export

- Quiesce at turn end. Hold turns, take a reflink snapshot, release. `--now` instead
  records the in-flight turn as a `pendingTurn`.
- Diff the home directory against the base home, including the `copies.json`
  destinations, and record deletions.
- Blobs: the record, home, transcript, logs, the full workdir, secrets, and the store
  paths from the `/nix` upper.
- Encrypt every blob with age (the rage crate). Recipients are the user's SSH keys by
  default; `--to` adds `ssh-ed25519`, `age1…`, `github:` or `gitlab:` users, or
  `@runner`.
- Look up the base: warn when it is unpublished, and offer `--with-base`.
- `rig session push <oci-ref>` pushes the overlay manifest with `subject`.
- Create-time `env` at rest moves to a file encrypted with the runner's key (it was
  plaintext `record_json`).

- **Done (export, push).** `rig session export <s> -o x.rig [--to …] [--now]` and
  `rig session push <s> oci://…`. The runtime cuts the overlay (`POST
  /v1/sessions/{id}/export`, administrative token): the snapshot is queued work in the
  session's turn FIFO, so it runs after the running turn and before any later one, and
  `--now` skips the queue. The plain parts stream (`rig_core::oci::overlay`) crosses only
  the authenticated channel; the CLI encrypts each part with age as it arrives, so
  plaintext never reaches its disk. The manifest carries part names and sizes, the base
  digest, recipient fingerprints and store paths, and nothing else in clear (no session
  name, no ref name). Measured: an idle `support` session whose workdir is this checkout
  exports in 1.9 s to 8.7 MB.
- **Deviation:** a workdir that is a git checkout carries `.git` and every file git does
  not ignore, not the whole tree. The first export of a host-bound checkout tried to copy
  46 GB of `target/`; build output and dependency trees are the importer's to rebuild. A
  non-git workdir still travels whole.
- **Not yet:** `--with-base`, `--exclude`, the list of secret-looking workdir files, the
  base `subject` descriptor (the manifest names the base by digest in
  `org.slopkit.rig.base`; a referrers-ready `subject` needs the base manifest's size),
  `--to @runner` and create-time `env` encrypted at rest (both need runner keys, phase 9).

**Tests:**
- An export of an idle session holds only blobs that differ from the base.
- Export waits for a running turn to finish.
- Nothing in the file is readable without the key.
- The secrets blob decrypts to the create-time `env`.

## 8. Overlay run, fork and move

- Resolve the base through the chain in spec section 5. A miss produces an actionable
  error.
- Fork into a new session: apply the home diff, install store paths into the `/nix`
  upper, unpack the workdir as `persistent`, import the transcript and logs, restore
  `guestWorkdir`, supply secrets, then start and resume the conversation with
  `session/load`.
- `rig session move <s> @runner`: stream runner to runner (or through the CLI when they
  cannot reach each other), wait for the new session to reach `idle`, then archive the
  source.

- **Done (run, fork, move).** `rig run ./x.rig` tells an overlay from an image archive
  by its manifest's `artifactType`, decrypts it on the CLI's machine and streams the plain
  parts to `POST /v1/sessions/import` (administrative; spooled to `$RIG_DATA_DIR/tmp`).
  `SessionRegistry::fork_overlay` installs the store parts through
  `rig_core::oci::import::StoreInstaller`, unpacks the workdir as a `persistent` workdir
  named by the new id, imports transcript and log rows, pins the agent to
  `agent#<base digest>`, and creates the session with a `homeSeed` that
  `session_fs::apply_home_seed` lays over the materialized home (then deletes the
  recorded paths) before anything starts. A pending turn replays once the fork is `idle`.
  The fork's name continues the image's NATO series (`support-alpha` → `support-bravo`).
  `rig run oci://…` costs nothing extra for images: the runtime's pull refuses an overlay
  manifest with `OVERLAY_REF_MARKER`, and only then does the CLI delete that failed record,
  `overlay::fetch` the manifest and blobs into a sealed file, and fork it.
  `rig session move <s> @runner [--keep] [--now]` exports, imports on the target under
  the same name when it is free, waits for `idle`, then stops the source; a target that
  cannot resolve the base gets its failed copy deleted, a hint naming the base digest, and
  the source keeps running. Measured locally: a fork from a file comes up in 1.6 s, from a
  registry in 1.9 s, a move between two runtimes in 4.4 s.
- **Deviation:** store parts install into the runtime's shared `$RIG_DATA_DIR/store`, not
  the fork's `/nix` upper. They are content-addressed, so sharing is safe and a second fork
  of the same overlay copies nothing. `move` always streams through the CLI (runner to
  runner needs runner keys, phase 9) and stops the source instead of archiving it, so
  `rig session resume` can bring it back.
- **Not yet:** the Nix VM conversation check with a stub model provider; base resolution
  beyond what a create already does (`--with-base`, the spec's chain).

**Tests:**
- A Claude Code and an OpenCode session continue the same conversation after export and
  import into a fresh runtime (a Nix VM check with a stub model provider).
- Running the same overlay twice gives two independent forks.
- `move` leaves the source archived and no file on disk.

## 9. Runner identity and the book

- Each runner has an ed25519 identity key. `did:key` is derived from it, and it is served
  at `/.well-known/rig`. The runner config documents the DNS `_rig` TXT record.
- Device-code login (`POST /v1/device/authorize`, an approval page in the runtime web UI,
  token polling), built on the existing token model with no second credential path.
  `store:write` is added to the scope list.
- `rig runner add|ls|rm|default|show`. The book moves to `runners.toml`, with tokens in
  the OS keyring when available. DIDs are pinned trust-on-first-use.
- Unknown runners: DNS discovery, then a prompt in a TTY, or in CI an error naming the
  exact command. `RIG_RUNNER_<NAME>` variables are supported.
- SSH public keys are uploaded at login and bound to the token's scopes.
- `rig runtime login|switch|list` are removed.

- **Done (identity, device login, book).** `rig_core::runner::RunnerIdentity`
  (`$RIG_DATA_DIR/runner/identity`, OpenSSH ed25519, 0600) gives the `did:key`, the
  `ssh-ed25519` age recipient and the future host key; `GET /.well-known/rig` serves them.
  The device grant is `/v1/device/authorize` + `/v1/device/token` + the `/device`
  approval page, minting through a new **durable** path in the one token model
  (`mint_durable`, hashed into `runner/tokens.json`), which also fixes connect-link tokens
  that died with every restart. `store:write` is a scope. Create-time `env` is sealed to the
  runner key at rest (`envSealed`). `rig runner add|ls|rm|default|show` over
  `runners.toml` (0600) with TOFU DID pinning; `rig runtime login|switch|list` are gone.
  `RIG_RUNNER_<NAME>[_TOKEN]`, the TTY prompt for unknown runners (exit 2 with the command
  otherwise), `@did:key:…` through the book, `--to @runner` (to the pinned DID), and
  sealed imports the runner opens with its own key. Verified locally: a device login
  approved by curl against a second runtime, `runner show` matching the pinned DID, and an
  overlay sealed `--to @box` run from a home with no SSH keys.
- **Deviation:** tokens stay in `runners.toml` (0600), not the OS keyring: the keyring crate
  does not link on the macOS cross build, and one storage path beats two. DNS `_rig` TXT
  discovery is not implemented; a hostname runner is discovered through
  `https://<host>/.well-known/rig` only. The DID is checked at `add`/`show`, not on every
  call, which keeps runs free of an extra round trip; phase 10's SSH transport checks it
  per connection as the host key.
- **Not yet:** SSH public keys uploaded at login and bound to scopes (needs the SSH server,
  phase 10).

**Tests:**
- Device-flow integration test.
- A pinned DID that later changes is refused.
- A non-TTY unknown runner exits `2` with the `rig runner add` hint.

## 10. SSH transports

- `rig runner dial-stdio` bridges stdio to the local runtime's Unix socket. `rig+ssh://`
  through the host's sshd uses it.
- A built-in SSH server (`russh`) in the runtime, with key-to-scope authentication:
  - the `rig-api` subsystem (an HTTP tunnel);
  - `<session>@` attaches to the TTY surface;
  - `<session>+shell@` opens a shell;
  - sftp and scp are rooted at the workdir, with `uploads/` mapped to `$HOME/uploads`
    and the `session_files` sensitivity rules applied.
- Every CLI command works over all three transports through one connector trait.

**Tests:**
- `rig run`, `logs -f`, `attach` and the closure push over each transport, against a
  runtime in a Nix VM.
- sftp refuses `.ssh` and other paths outside the workdir.
- A key bound without `acp` cannot attach.

**Done (phase 10):**
- `ssh://` runners through one loopback connector (`rig-cli/src/runtime/ssh.rs`), probing the
  built-in server, then sshd + `rig runner dial-stdio` → the runtime's Unix socket.
- The built-in server (`RIG_SSH_LISTEN`): host key = runner identity, public-key login bound
  to durable tokens (`POST /v1/ssh-keys`, uploaded at `rig runner add`), the `rig-api`
  subsystem carrying the key's scopes.
- Checked by hand with real OpenSSH against the built-in server and a stand-in ssh for sshd:
  `session list`, `run -d`, `logs` at 0.3 s each; an unbound key is refused.
- **Bugs found on the way:** `io::copy` between two descriptors splices and held each
  request until EOF; a ControlPersist master spawned from a connection kept rig's stderr open
  for a minute.
- **Not yet:** `<session>@` attach and `<session>+shell@` on the built-in server (attach and
  shell already work through the tunnel's WebSockets: `rig attach … --runtime ssh://…`);
  sftp/scp; pinning the built-in host key from the book's DID (today ssh's own
  `known_hosts` decides); a Nix VM test per transport (manual for now); post-quantum
  key exchange (russh pinned to 0.54 by `age`'s `ml-kem`).

## 11. Remote runs: closure push and workdir sync

- `POST /v1/store/missing`, `PUT /v1/store/paths/<hash>` (verified against the NAR hash
  before the path becomes valid), and `POST /v1/images` to register an image by digest.
- `rig run <local-agent>@prod` pushes only the paths the runner lacks, with byte progress.
- Autobahn sync moves out of `rig acp` into a shared `rig-cli/src/sync/` module. `rig run`
  and `rig attach` start it on remote runs with the cwd at the same guest path, and stop
  it, after a final flush, on detach.

**Tests:**
- Pushing a closure the runner already has sends zero bytes.
- A tampered path is rejected.
- A file edited on either side syncs in both directions during a run.

**Done (phase 11):**
- `POST /v1/store/missing` and `POST /v1/images`, gated by `store:write`.
- `rig run <workspace-agent>@runner` and `rig run ./x.rig@runner` push to a remote runner.
  Checked against a scratch runner over SSH: 14 of 79 paths (59.6 MB) on the first run, 0 bytes
  on the second, then a real turn.
- `rig-cli/src/sync/` (moved out of `rig acp`) with `RunSync` for `rig run`.
- Exec channel `{"eof":true}`, found because Autobahn's agent upload never finished.
- **Deviation:** one `POST /v1/images` carrying an image file with the missing layers instead
  of `PUT /v1/store/paths/<hash>` per path. One stream, the archive importer's NAR check, and
  no partially registered closure. `rig run` syncs once per turn (`autobahn sync`) instead of
  running a watcher, so it never touches the user's Autobahn configuration.
- **Not yet:** `rig attach` does not sync. A file push sends the whole file, not only the
  missing layers. End-to-end sync is unverified: the nix-built Autobahn agent cannot start
  in a session root that lacks its glibc (see AGENTS.md). Up to the agent start it was
  checked by hand: the shim, the exec channel moving 3 MB in 0.4 s over SSH, and the upload.

## 12. TTY surfaces and the session environment

**TTY surfaces**

- A layer option `tty` (in the `modules/agent` schema), collected into `runtime.json`.
- Claude Code: its CLI.
- OpenCode: `opencode attach` against the session's server.
- Flue: a new `flue-tui` package in `layers/flue`, an ACP terminal chat client.
- Agents with no `tty` fall back to following the transcript read-only.

**Dev environments**

- Detection: devenv, then flake, then shell.nix and default.nix, then `.envrc`.
- Evaluation in a separate eval sandbox: a read-only copy of the inputs, no access to
  sessions or secrets, egress only to the substituters and the lockfile's input hosts.
- Results cached per lock hash, with the closure exposed read-only in the session.
- The environment is applied to every process (harness, services, MCP, hooks, shell,
  exec, TTY, SSH), with the workspace winning over the agent. Agent binaries are invoked
  by absolute store path, and the runtime-owned variables are reapplied last.
- `shellHook`, `enterShell` and `.envrc` run before every process start.

**Nix checks**

- `tty` is collected, and later compose entries win.
- `flue-tui` builds.

**Runtime tests**

- A devenv workdir puts its `cargo` on `PATH` for the harness, `exec` and `shell`.
- A devshell that shadows `opencode` does not replace the harness binary.
- The eval sandbox cannot read another session's home.
- A changed lock hash re-evaluates the environment.

**Done (phase 12, dev environments):**
- `dev_env` detection, the fingerprint cache, the eval sandbox, closure copy, and application
  in `bwrap_enter_args` (one place, so every process gets it).
- Checked against a scratch runner with a flake devShell (`hello`, a variable, a shellHook):
  14 s first evaluation; `rig shell` and exec both see `hello`, the variable and the hook's
  export, and `HOME` stays the runtime's. The eval sandbox flags were checked to hide
  `$RIG_DATA_DIR/sessions`.
- **Deviation:** evaluation happens at session start, not before every process. A changed
  lock applies at the next start, and the hook runs before every process. Egress from the eval
  sandbox is not restricted to the substituters. `.envrc` is not run (no direnv).

**Done (phase 12, TTY surfaces):**
- `tty = { command; service; env; }` on layers and agents (`modules/agent/tty.nix`), collected
  last-wins with the agent overlay last, written to `runtime.json` `tty`. Nix check
  `tty-surface` proves the later layer wins and an agent without one gets no key.
- `GET /v1/sessions/{id}/tty/ws` runs it under a PTY with the harness env plus the named
  service's rebound env; the attach info advertises it as `tty`. `rig attach` and a promptless
  `rig run` use it; `rig attach` with no terminal and no agent process follows the transcript.
- OpenCode: `harness/opencode/tty.sh` runs `opencode attach` on the rebound listen address and
  the `acp-session.json` conversation.
- **Deviations:** no Claude Code terminal, because no layer ships the CLI (a layer that does
  declares `tty = { command = [ "claude" ]; }`). No `flue-tui`: a terminal client posting to
  the Flue service would bypass the runtime's turn queue, transcript and context merge, which
  `rig run`'s line chat already goes through, so Flue keeps the line chat.

## Docs

`AGENTS.md` is updated in the phase that changes each contract: addresses (2), images
(4–6), overlays (7–8), runners (9–11), `tty` and the environment (12). The rig website's
documentation moves with each phase.

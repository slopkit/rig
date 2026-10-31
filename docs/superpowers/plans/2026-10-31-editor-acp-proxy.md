# Plan: editor ACP proxy, commit by commit

**Status:** In progress
**Date:** 2026-10-31
**Design:** [Editor ACP proxy design](../specs/2026-10-31-editor-acp-proxy-design.md)
**ADR:** [Editors drive rig agents over ACP](../../adr/2026-10-31-editor-acp-proxy-adr.md)

Eleven commits on `master`. Each one builds, passes its own tests, and can be
reviewed without reading the next. Commits 2 and 3 carry the widest change, so they
are split by concern: the sandbox first, the consumers second.

## 0. Docs

Spec, ADR, this plan, the ADR index, and the `AGENTS.md` doc index.

**Done when:** links resolve, and the index lists both files.

## 1. One token model

`SessionTokenStore` becomes the only token component. It holds scopes for the global
bearer, session tokens, login tickets, and connect tickets, and one middleware
validates all of them. New scopes: `session:create`, `upload`.

Files: `rig-runtime-core/src/web.rs`, `rig-runtime/src/main.rs`,
`acp_transport.rs`, `web.rs`.

**Tests:** a scope matrix (each scope against each route), and the existing bearer,
session token, and login ticket tests unchanged.

**Risk:** authorization regressions. The scope matrix test is the guard, and it is
written before the refactor.

## 2. Guest workdir path identity

`SessionFs`, `SessionSpec`, the create request, and `meta.json` carry a guest workdir.
`bwrap_enter_args` binds the host workdir at that path, creates ancestor directories
above the read-only root, `--chdir`s to it, and symlinks `/home/agent/workdir` to it.
The `./x` rewrite becomes guest-workdir relative.

Files: `bwrap.rs`, `session_fs.rs`, `session.rs`, `schemas.rs`, `backends/nix.rs`,
`rig-cli/src/runtime/session.rs`.

**Tests:** argv tests for a client path whose ancestors do not exist, and for the
default path. An end-to-end assertion that a session created with a client path sees
its files at that path and that the symlink resolves.

**Risk:** the highest in the plan. Layers that assume `/home/agent/workdir` exist as
a real directory must keep working through the symlink.

## 3. Consumers of the guest path

Shell PTY cwd, the files virtual root, `CI_PROJECT_DIR`, the ACP service `cwd`, and
the layer notes in `AGENTS.md`.

Files: `ws.rs`, `session_files.rs`, `backends/nix.rs`, `harness_runner.rs`,
`acp_work.rs`.

**Tests:** files listing and preview through the virtual root, git status and diff,
and a trigger session (no client path) staying on the default.

## 4. Exec channel

`GET /v1/sessions/{id}/exec/ws`. Spawn inside the session root with pipes, no PTY,
stream stdin, forward stdout and stderr, return the exit code. `rig` gets a client for
it.

Files: `ws.rs`, `main.rs`, `rig-cli/src/runtime/` (new module).

**Tests:** `uname -m`, a 5 MiB blob through `cat >`, a non-zero exit code, and
authorization refused without a token.

## 5. ACP contract in the runtime

`session/new` honors `cwd` and `_meta.rig`, `agent` is required and the error lists
the catalog, `backend` defaults to the runtime default, `session/load` resumes,
`session/list` answers filtered by agent and workdir.

Files: `acp_transport.rs`, `sessions.rs`.

**Tests:** ACP tests with a fake argv agent covering each case, including the missing
agent error and load resuming a stopped session.

## 6. `rig acp` core relay

The proxy: stdio, WebSocket, `initialize` locally, id remapping per direction,
verbatim forwarding, prompt streaming, cancel, pinned `--session` with transcript
replay, prompt content mapping (text, resource link, image), and stderr diagnostics.

Files: `rig-cli/src/acp/`, `rig-cli/src/cli/commands/acp.rs`, `Cargo.toml`.

**Tests:** a scripted ACP client over stdio against a real local runtime and a fake
argv agent: the full sequence, id remapping under concurrent requests, and pinned
mode.

## 7. Uploads

`POST /v1/sessions/{id}/files?path=…` writing under `$HOME/uploads/`, a raised body
limit, shared path and sensitive-name filters, a method-aware auth check (a `POST`
needs `upload`, a read does not), and the ACP prompt mapping: resource links become
their path, images are uploaded as `images/<uuid>.<ext>` and referenced by path.

Files: `main.rs`, `session_files.rs`, `client.rs`, `acp/relay.rs`.

**Tests:** round trip, the virtual root listing the upload, binary safety, size
limit, traversal and sensitive-name rejection, scope separation, and the prompt
mapping for text, resource links, and images.

**Found while building:** the chat composer is the `@slopkit/chat` element from a
separate package, not this repo, so its paperclip attachment is a change there.
The endpoint this repo ships is what that element will call.

## 8. Remote endpoint

`rig acp --runtime <url|book-name>`, endpoint resolution through the existing
components, TLS trust unchanged, scoped token preferred, and remote workdirs
(`persistent` and `clone`) selectable.

Files: `rig-cli/src/acp/`, `rig-cli/src/runtime/`.

**Tests:** the proxy against a TLS runtime on localhost with a misconfigured
certificate, asserting the error names the fix.

## 9. Autobahn over the exec channel

The `AUTOBAHN_SSH` shim (`rig acp-rsh`, hidden), the group in
`~/.autobahn/config.toml` with its stanza and removal, the watcher lifecycle, and
teardown on stdin close.

Files: `rig-cli/src/acp/sync.rs`, `rig-cli/src/cli/commands/acp.rs`.

**Tests:** argv parsing against the invocation Autobahn's `ssh_argv` builds, the
shell wrapping of its one-string command, group add/replace/remove against a
sample config, group naming, shim quoting, and the policy that a missing
`autobahn` binary is a message, not a failed session.

**Not verifiable here:** autobahn is not on this machine and not in nixpkgs, so
the watcher's own flags (`autobahn watch`) are unproven until someone runs it
against a real binary. Everything on our side of the seam is pinned by tests.

## 10. Handing work back

Connect tickets (`POST /v1/connect-tickets`, redeemed by the ticket alone), the
scoped `session:create` route, the session page's connect block, the `rig://` link
(`rig acp --link`), the Zed config writer, the T3 snippet printer, and the `.desktop`
template.

Files: `main.rs`, `web.rs`, `rig-cli/src/acp/editor.rs`, `cli/commands/acp.rs`,
`assets/rig-connect.desktop`, docs.

**Tests:** a ticket redeeming once into a token that creates sessions and nothing
administrative, a session-bound token being refused session creation, link
round trip, Zed entry merge (and the comment guard), T3 rows, and the page block
appearing only with a token.

**Version:** the ACP and HTTP contract moved, so `VERSION` requires the release
bump. The default-branch pipeline does that on push (`set-version`).

## Verification before each commit

`cargo test` for the touched crates, `bun run test:nix` when `modules/` or `layers/`
move, and `cargo clippy` clean. The manual editor check (T3 and Zed) is done once at
commit 6 and again at commit 10, with pasted evidence.

## Not planned here

Editor MCP forwarding, editor permission prompts, ACP v2, a terminal ACP client,
and a macOS `rig://` handler. All are recorded in the design's open gaps.

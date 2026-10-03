# Rust runtime rewrite — plan

- **Date:** 2026-10-03
- **Branch:** `runtime-rust` (worktree `.worktrees/runtime-rust`)
- **Status:** In progress

## Goal

Reimplement the `runtime` project (today Bun/TypeScript, ~9.5k LOC + 1.8k web +
10.5k tests) in Rust with full feature parity, then delete both TS trees. Include
targeted improvements (no Bun at runtime, embedded assets, no global mutable
state, real landlock fs enforcement, shared `rig-core`).

## Workflow

- Worktree `runtime-rust`; **no Agency / `.slopkit`** files.
- `runtime-rs/` Cargo workspace alongside the TS `runtime/`; delete TS
  `runtime/` and `rig/` only at the end.
- Final merge via workmux.

## Crate layout

```
runtime-rs/
  Cargo.toml                 # workspace
  crates/rig-core/           # shared with the CLI (MSRV 1.85)
  crates/rig-runtime-core/   # domain: sessions, backends, fs, acp, triggers (MSRV 1.88)
  crates/rig-runtime/        # bin: axum server + web assets
```

`rig-core` is extracted by **moving** modules out of `rig-cli` and refactoring the
CLI to depend on it, guarded by the CLI's 353 tests. The CLI keeps thin facade
`mod.rs` files re-exporting the moved modules so its call sites are unchanged.

`rig-core` owns: `core::{error,http,env,paths,url,card,image_ref,nix_system,atomic,async_rt}`,
`nix::{bin,build,cache,eval,source}`, `registry::{s3,local_images,pull}`,
`analytics::{client,config,event,install_id,lifecycle,sanitize}`,
`session::{agent,secrets,secrets_s3,secretspec_util}`. It must not depend on ACP or
on CLI-only code (`cli`, `runtime`, `core::{output,root,version}`).

## Stack

tokio; axum + axum-server(rustls) + `axum::extract::ws`; rcgen; rusqlite (bundled)
behind a blocking writer; portable-pty; landlock (Linux); rust-embed; reqwest;
serde; ramhorns with a no-op encoder (Mustache identity escape); `hmac`/`sha2`;
the `nix` crate for signals. `agent-client-protocol` is used by the runtime crates
only (MSRV 1.88 / edition 2024); `rig-core` stays 1.85 / edition 2021.

## Contract

Preserved: sessions REST, attach/shell/logs WS, auth (bearer/cookie/login-ticket),
`GET /healthz {ok,service,version}`, on-disk layout + SQLite schema, materialize
JSON files (`services.json`, `mcp.json`, `harness.json`, `runtime.json`,
`copies.json`, sandbox, secrets). **Changed:** inbound ACP moves to the official
ACP Rust SDK standard transport → bump `runtime/package.json` and republish.

## ACP

- **Outbound** (harness): `agent-client-protocol` `Client` (Stdio / `AcpAgent`).
- **Inbound**: SDK `Agent` + `agent-client-protocol-http` server at `/v1/acp`
  (POST / GET-SSE-or-WS / DELETE; `acp-connection-id` / `acp-session-id`),
  wrapped in our bearer/cookie auth. Runtime session id == ACP `sessionId`.
  `session/new` creates a runtime session (agent from `_meta.agent` or default);
  `session/load` attaches to an existing session and **replays** from the
  persisted update log. No bespoke re-emit and no separate updates WS.
- **Browser**: `<slopkit-chat>` becomes a proper ACP client (see Out-of-repo).

## Backends & sandbox

`async_trait` `Backend` (`id`, `capabilities`, async `create`/`suspend`/`resume`/`stop`)
+ `Box<dyn>`; `nix` real (bwrap argv ported verbatim), `firecracker` status stub.
attach/shell generic. Landlock applied in a child `pre_exec` (no_new_privs →
landlock_restrict_self → exec bwrap): reads allowed, writes denied by default
except home//tmp//dev + `fsWriteAllow` static prefixes; unmappable patterns are a
build error. secret-guard keeps the LD_PRELOAD shim verbatim.

## Sessions / process model

Actor-per-session (mpsc mailbox) under a single `SessionRegistry`; recovery pool of
4 on listen; graceful shutdown; no process-global mutable maps.

## Triggers

Vendor-blind engine; `handler` is an **argv list** (or a shell-free split string),
executed in the session sandbox like `mcp`/`services`; envelope on stdin, provider
secrets via secret-guard, cwd = agent home, 10 s timeout, `trigger` log frames.
Default handler runtime: **QuickJS-ng** shipped in the root with a small
`process`/`fetch` prelude; `eyes.ts` → `eyes.js`.

## Web

Port `web/page.ts` to Rust; embed the built `web-transcript` via `rust-embed`
(build-time Vite only). Logs WS stays for the Process tab; the session chat uses
`<slopkit-chat>` (proper ACP) — **do not** emit ACP updates on the logs WS.

## Release / deploy

`/healthz` version from `runtime/package.json` via `build.rs`; publish Rust
binaries under the same `rig-runtime/<version>` generic package and artifact
names; Docker builds a static-musl binary into the `nixos/nix` image (no Bun at
runtime), `privileged=true`. **Drop darwin runtime artifacts.** Fix the CLI
runtime-download fallback (`generic/rig` → `generic/rig-runtime`).

## Testing

Port pure-logic tests first (bwrap argv, secret-guard, triggers, session-names,
parts, bytes) as TDD specs; new Rust HTTP/WS integration tests; black-box
conformance; cross-language ACP conformance (TS client ↔ Rust server).

## Phasing (milestone commits)

1. Extract `rig-core`; refactor `rig-cli`; CLI tests green.
2. Workspace + server skeleton: TLS, auth, `/healthz`, sqlite session store,
   session CRUD.
3. `nix` backend: session fs, bwrap, services/MCP/harness, ACP bridge.
4. attach/shell/logs WS.
5. Web UI + embedded assets.
6. Triggers.
7. secret-guard.
8. Analytics.
9. firecracker stub.
10. Publish/deploy; delete TS `rig/` and `runtime/`.

## Out-of-repo (sequenced)

- `slopkit/ui` (`/home/wito/Projects/viber-kit`): make `<slopkit-chat>` a proper
  ACP client (pinned TS SDK 1.7.0 + ws/http transport). **Release `master` to
  `ui.slopkit.dev` before the runtime relies on it.**
- **Roast** moves to the new chat in a **background subagent, in parallel, once
  the chat is ready.**

## Definition of done

Every route from the runtime map implemented; ported pure-logic tests green; Rust
HTTP/WS integration tests; black-box ACP conformance; the Rust CLI's
`session create/list/attach/shell` + ACP prompt runs against the Rust runtime;
preview deploy healthy; `/healthz` handshake; TS trees deleted;
`cargo clippy -D warnings` + `cargo fmt --check` clean.

# SlopKit Rig

How each subsystem works: [`docs/architecture/`](./docs/architecture/README.md). Accepted
decisions: [`docs/adr/README.md`](./docs/adr/README.md). Design drafts, plans, research and the
roadmap: `docs/superpowers/`. Domain terms: [`CONTEXT.md`](./CONTEXT.md).

## No backwards compatibility

There are no users yet. Change a contract instead of keeping a shim: on-disk layouts, card
fields, API shapes and published image formats all move freely. When an image or store format
changes, republish; never detect and unpack an older layout.

The runtime contract is versioned by the root `VERSION` (mirrored in `package.json` and
`client/package.json`). The default-branch pipeline bumps it on every code change, and the CLI
restarts a background runtime whose `/healthz` version differs from its own. That is the only
negotiation: `/healthz` reports `{ ok, service, version }`, never a capability list.

## Product boundaries

- The CLI (`rig-cli/`) calls a runtime (`runtime-rs/`) over its API (TLS plus token) and never
  embeds one. A runtime feature goes in `runtime-rs/`, never in the CLI.
- The hub (`hub/`) is postponed: build nothing there. When built, it browses and publishes
  registry entries and never runs agents; fetching layers from a registry needs no hub.
- The product website and user docs live in `slopkit/rig-website`, not here.

## Nix is the only eval and build path

Nix evaluates and materializes on purpose: one composition semantics, cacheable builds, local
and remote layers interchangeable, no drift between devenv and materialize. That is an
architectural constraint, not an implementation detail.

- Read layer and agent declarations only through `nix eval` of `rig.lib.workspace` / the
  engine's `lib.eval` (`.#rig.catalog`), wrapped once by `rig_nix::eval`. No regex or hand
  parser over `default.nix`, no second eval path.
- Build composed artifacts in Nix: extend the engine flake (`modules/agent/`) or the agent
  flake. The CLI runs `nix build <agent-flake>#default -o <dir>`; Rust never copies store
  outputs into a hand-made tree and never merges layer files.
- Rust orchestrates: arguments, flake refs, `nix build` / `nix eval`, the runtime API. Layer
  merge semantics stay in Nix.
- Prove composition with flake `checks` (`bun run test:nix`), which depend on Nix alone.
- The repo-root devenv is developer tooling only: no agent layers, no devenv profiles
  ([ADR](./docs/adr/2026-09-01-root-devenv-dx-only-adr.md)). Agent toolchains live in session
  roots.

When tempted to parse Nix in Rust, merge files in the CLI, or rebuild a store tree by hand,
extend the Nix side instead.

## Tokens and session ownership

- One token model (`rig_runtime_core::tokens`): one `validate`, one `redeem`, one revocation
  rule. Routes ask for a scope; to grant something new, add a scope, never a second
  credential path.
- `Token::reaches_session` alone decides who reaches a session, for HTTP routes, WebSockets,
  SSH and ACP. Change ownership there, nowhere else.
- Only a one-time connect ticket may travel in a URL. Never put the administrative token in a
  link.

## Secrets

- A layer names its secrets; the runtime names none. It holds no allowlist of secret names,
  no `KIT_TOKEN_<ROLE>`, no hardcoded `CI_*` key or forge host. A host variable no composed
  layer declares never reaches a session.
- One precedence on every surface (`rig_runtime_core::session_secrets`): layer secrets < the
  creating token's bag < create-time `env`, then context env and fixed values.
- Secret values never appear in API responses, logs or session overlays, and never sit
  unencrypted in a root filesystem or snapshot.

## Session sandbox

A session reads untrusted text and its files and config are the tenant's; on a root runtime
the runtime must never act on them with its own privileges
([session isolation](./docs/architecture/session-isolation.md)).

- Touch a session's home or workdir only through `beneath::Root` (by descriptor, no link
  followed): no path-based `std::fs` call on a session path, no `cp`, `chmod -R` or
  `chown -R` subprocess.
- Run git on a session repo only through `session_git::git_output`; never add
  `safe.directory=*`. Never put a tenant's workspace source into the shared store.
- Every new sandbox spawn site starts bwrap with `env_clear()`. Read the runtime's env with
  `rig_core::core::env::var`/`var_os`, never `std::env::var`.
- Never derive a session uid from a path's owner, and give no sandbox process spawned from a
  pool thread `--die-with-parent` (the holder, workdir clones).

## Performance

Download time, launch time and time to first token are features. Add no serial step or extra
round trip to pull, session create or the first turn; checks that need a network call (a
runner's pinned DID, a registry probe) run at setup, not on the hot path. The runtime reads a
session's transcript and logs when a client attaches, never every session at startup: a
startup replay OOM'd production.

## Naming

- Layer names and ids, their `layers/<name>` directories, repo file names and skill ids are
  kebab-case. Nix option keys, generated artifacts and JS/TS identifiers are camelCase.
- The user-facing name is `rig`; Nix uses `layer`, `agent`, `rig.layers`, `rig.catalog`,
  `rig.lib.workspace` and `rig.lib.eval`.

## Analytics

The CLI and runtime report to `analytics.slopkit.dev` through the `slopkit-analytics` crate
(event catalog and panel: the `rig-analytics` repo). Telemetry is on by default and
`rig config analytics on|off` toggles it. Send only aggregate counts and timings: no paths,
argv, tokens, payloads or session names. The runtime owns session, turn and trigger events;
the CLI never counts them again.

# Future features & planning backlog

Not in v1 scope. Park ideas here so the core design stays focused.
When promoting an item, move it into a dated design spec under `docs/superpowers/specs/`.

Status key: **deferred** = planned later; **unlocked** = options under consideration, no choice made.

---

## Projects & delivery

Three products: **`rig`** (CLI), **`runtime`** (session lifecycle + backends), **`hub`** (website). See root `AGENTS.md`.

| Project | Focus | Notes |
|---|---|---|
| **rig** | Compose, pull/push, registry client, materialize, call runtime | Active — implement now |
| **runtime** | Sessions, TLS API, backends, attach/ACP | Active — separate package/process |
| **hub** | Browse/search/publish UX | **Postponed** — scaffold only (`hub/`); see below |

## Hub website (**deferred**)

Human-facing registry site. Product boundary and purpose: [`hub/AGENTS.md`](../../hub/AGENTS.md).
Design draft: [`specs/2026-08-30-hub-design.md`](./specs/2026-08-30-hub-design.md).

Do **not** build the Next.js (or other) app until this item is promoted off the roadmap.

- [ ] Hub website — browse/search agents & layers, docs, install one-liners.
- [ ] Hub implementation plan under `docs/superpowers/plans/`.
- [ ] Align hub catalog model with the rig registry client entry shape.
- [ ] Registry backend we host (auth, ACLs, publish) if not only Cachix/GHCR.
- [ ] Signing & provenance — sigstore/cosign; nix sig keys.
- [ ] Mirror / multi-registry sync.

## Registry (rig client)

**rig:** registry **client** — named registries, pull/cache (nix and/or OCI). Remote layer fetch from day one (independent of hub UI).

## Harness adapters

v1 materializes **every supported harness** via `modules/harness/` (OpenCode + Claude Code): native skills, portable hooks, portable models. Research: `research/2026-08-30-harness-hooks.md`. Spec: `specs/2026-09-01-native-skills-harness-modules-design.md`.

As of 2026-10-08 Flue honors portable hooks too (`session.start`, `prompt.submit`, `session.idle`, `tool.after`; `tool.before` stays deferred below): [`specs/2026-10-08-flue-hooks-and-session-tokens-design.md`](./specs/2026-10-08-flue-hooks-and-session-tokens-design.md).

Still deferred (add a harness module; do not special-case in `materialize.nix`):

- [ ] Flue `tool.before` — a blocking pre-tool hook needs an agent-module sandbox tool wrapper
- [ ] Cursor hooks + skills
- [ ] VS Code agent hooks
- [ ] Windsurf Cascade
- [ ] Pi extensions
- [ ] Codex hooks.json / adapters
- [ ] Port `layers/opencode` to OpenCode 2.x (`opencode serve` / background service; `acp` lost `--cwd/--hostname/--port`, `attach` is gone). The layer holds OpenCode 1.18.25 from the pre-2026-12-19 nixpkgs until then.

## Additional / alternate runtime backends (deferred, **unlocked**)

v1 implements **`firecracker`** + **`nix`** only (see `AGENTS.md`). Nothing below is locked.

| Option | Platforms | Durable RAM suspend | Notes |
|---|---|---|---|
| **QEMU** | Win / Linux / macOS | Yes | Leading 3-OS MicroVM option |
| **Microsoft Quicksand** | Win / Linux / macOS | In-session RAM yes; persistent save = disk-only | Python API; laptop UX |
| **`container` (OCI)** | Anywhere containers run | **No** | Fallback on stock K8s; no pretend parity with Firecracker suspend |
| **Kata `kata-fc`** | Linux K8s + KVM | Via Kata/FC — integrate carefully | K8s RuntimeClass path to Firecracker |
| **libkrun** | Linux + macOS (Apple Silicon) | Snapshot emerging | No Windows |
| **Cloud Hypervisor** | Mostly Linux | Snapshot + migration | Migration/hotplug/GPU escape hatch |

Research: `research/2026-08-30-microvm-choice.md`, `research/2026-08-30-suspend-resume.md`.

- [ ] Pick Win/macOS (or 3-OS) backend when needed.
- [ ] Keep guest/agent contract stable across backends.

### Container backend fallback (deferred, **unlocked**)

Optional runtime backend id: **`container`** (Docker / Podman / stock K8s pods).

- [ ] Implement `container` backend for clusters **without** KVM / Firecracker.
- [ ] Run the same agent stack (harness + layer services) inside an OCI container/pod.
- [ ] **Hard constraint:** no Firecracker-style durable RAM suspend — stop/restart **reboots** in-guest services (e.g. Postgres). APIs must not advertise memory resume for this backend.
- [ ] Document capability matrix: `firecracker` = suspend/resume; `nix` / `container` = no RAM suspend.

### Kubernetes + Firecracker (deferred, **unlocked**)

There is **no** stock kubelet “Firecracker module.” Integration options (pick later; none locked):

- [ ] **(1) Runtime on KVM nodes** — privileged DaemonSet / static pods / bare-metal agents with `/dev/kvm`; we own lifecycle + **our** Firecracker snapshots (best fit for durable suspend).
- [ ] **(2) Kata Containers `kata-fc`** — RuntimeClass with Firecracker as VMM; container-shaped UX; integrate carefully with our session/snapshot model.
- [ ] **(3) firecracker-containerd** — containerd → Firecracker shim; more plumbing between CRI and microVMs.
- [ ] Compare (1)–(3) for ops cost, snapshot fidelity, and density; choose when we need cluster-native deploy.

## Runtime & sessions (beyond MVP)

- [ ] Multi-tenant runtime fleet / autoscaling workers.
- [ ] **Runner pools / groups** — `deepwriter@gpu` resolving to a group with placement (least-loaded, affinity); the universal address already reserves the runner slot. See [`specs/2026-11-29-run-export-overlays-design.md`](./specs/2026-11-29-run-export-overlays-design.md).
- [ ] **Overlay follow-ups** — Firecracker memory in overlays (`--with-memory`), `--private-paths` (encrypt store-path annotations), overlay chains (overlay of an overlay), create-time env at rest in OS keyring / KMS.
- [ ] Session search, retention policies, audit export.
- [ ] **Audit log** — append-only session/tool/access audit (roadmap; not v1).
- [x] Webhook ingress as installable layers — see [`specs/2026-09-12-layer-triggers-design.md`](./specs/2026-09-12-layer-triggers-design.md).
- [ ] **TTY ↔ web harness fallback** — if only web is up, TTY attach shows URL; if only TTY is up, web UI shows web shell.
- [ ] **Writable session store follow-ups** — bwrap ≥ 0.11 capability check, overlay upper quota/GC, Attic promotion of upstream-signed paths, overlay for the `rig shell` PTY and trigger-handler probe. See [`specs/2026-10-08-writable-session-nix-store-design.md`](./specs/2026-10-08-writable-session-nix-store-design.md).

## T3 Code box (parallel tracks)

Promoted 2026-12-19. ADRs: [T3 Code box](../adr/2026-12-19-t3-code-box-adr.md), [agents as ACP models](../adr/2026-12-19-agents-as-acp-models-adr.md), [JWT tokens and secret bags](../adr/2026-12-19-jwt-tokens-secret-bags-adr.md). Tracks are independent; work them concurrently.

- [x] **M1** agents as ACP models — [spec](./specs/2026-12-19-acp-agents-as-models-design.md)
- [x] **M2a** `claude-code` layer — [spec](./specs/2026-12-19-claude-code-codex-layers-design.md)
- [x] **M2b** `codex` layer — same spec (`layers/codex`, `agents/codex`)
- [x] **M3** stopped-session aging, soft fallback on load, `rig shell .` — [spec](./specs/2026-12-19-t3-session-lifecycle-design.md)
- [x] **M4a** NixOS module `services.rig-box` — [spec](./specs/2026-12-19-rig-box-design.md); `nixosModules.rig-box`, end-to-end VM test `checks.x86_64-linux.rig-box`
- [x] **M4b** `rig box setup` for other Linux — same spec (`rig box setup`, `rig box status`)
- [x] **M4c** built-in SSH server: session-addressed `exec`, `shell`, `direct-tcpip` — same spec
- [x] **M6** JWT tokens, secret bags, file secrets, child tokens — [spec](./specs/2026-12-19-token-secret-bags-design.md). Done: format, bags, children, injection and reseal, file secrets, CLI, ACP over WebSocket and HTTP, the web start form, SSH keys carrying their JWT's bag, revocation retiring sessions, one ownership rule (connect-link tokens reach only their own sessions). Not done, by design: the Firecracker backend's env (stub), Agency moving to child tokens (its own repository; the calls are in the spec's "What Agency calls").
- [ ] Later: session isolation (network namespaces with loopback forwarding for previews, Landlock), T3 inside a rig session, confidential VMs with attestation, T3 upstream wishes (per-provider terminal command, "Add environment → Rig")

## Protocols & clients

- [ ] Native ACP remote transport once the Streamable HTTP/WebSocket RFD stabilizes (drop custom bridge if possible).
- [ ] **AG-UI** façade for non-editor UIs (hub dashboard, Slack/Teams) — ACP remains the coding-agent streaming API.
- [ ] A2A agent cards for cross-org agent delegation (not editor attach).

## Portable binaries (deferred)

`rig` and `rig-analytics-collector` are compiled on NixOS, then `rewriteLinuxInterpreterToFhs` patches leftover `/nix/store` `PT_INTERP` to `/lib64/ld-linux-x86-64.so.2` (or the aarch64 FHS loader). `install.sh` wraps that ELF on NixOS.

Keep the rewrite until portable builds run on a non-Nix host (Ubuntu CI or container) with official Bun. Then drop the patcher for both binaries.

- [ ] Compile published Linux/macOS artifacts with official Bun on Ubuntu (or equivalent), not NixOS.
- [ ] Remove `rewriteLinuxInterpreterToFhs` from `rig` and the analytics collector once CI proves the ELF already requests the FHS loader.
- [ ] Keep the NixOS `install.sh` wrap; that host still has no `/lib64/ld-linux`.

## Build & toolchain

Rust has one compiler, stable `1.99.1`, the same release cram, gawk and roast pin. It builds `rig-cli/` and `runtime-rs/` from CI, the three `scripts/build-*.sh` (which source `scripts/lib/rust-toolchain.sh` for the pinned shell), `devenv.nix`, and `layers/rust`. The release sits in `rust-toolchain.toml` and `rig-cli/rust-toolchain.toml`, and the `rust-toolchain-drift` job runs `scripts/check-rust-toolchain.sh`, which fails when those pins disagree, when a pin goes missing or asks for an unpinned channel (`nightly`, `stable.latest`), or when a remote flake reference loses its rev. Every compile, CI and dev shell, goes through `mbx`.

- [x] **Decide nightly against stable.** Stable won. The 2026-10-08 nightly regressed the runtime 46% on a cold release build, 53% warm, 176% on clippy, 109% compiling tests, and 35% on its musl cross build, and no crate used a nightly-only feature. Those numbers are in [`research/2026-10-09-rust-nightly-toolchain-pin.md`](./research/2026-10-09-rust-nightly-toolchain-pin.md). To compare a nightly again: `bash scripts/measure-rust-toolchains.sh --toolchain pinned`, then `--toolchain nightly-<date>`, then `--summarize`.

## Authoring UX

- [ ] Thin TOML/YAML layer frontend that compiles to Nix modules.
- [ ] Layer test harness (`kit test-layer gitlab`).
- [ ] Visual layer graph (depends / stack).

## Runtime (Linux / Firecracker focus for now)

- [ ] Warm-pool of **session-derived** snapshots (after initial config) — not shared public/global warm templates.
- [ ] Spot / ephemeral backends with session resume across hosts.
- [ ] **Firecracker** suspend/resume (`kit suspend` / `kit resume`) — Linux/KVM workers; relative session dirs; post-resume clock/network hooks. See `research/2026-08-30-microvm-choice.md`.
- [ ] Diff/incremental memory snapshots + UFFD page streaming for large agents.
- [ ] Cloud Hypervisor only if migration/hotplug/GPU forced (unlocked escape hatch).

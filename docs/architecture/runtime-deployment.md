# Runtime backends and deployment

## Backends (split; pluggable)

Backends are a **first-class seam**. The **runtime** project never assumes one VMM.

| Backend id | Role | Memory suspend (Postgres hot) | Platforms (v1) |
|---|---|---|---|
| **`firecracker`** | Production sandbox microVM | **Yes** (Firecracker snapshot) | Linux/KVM |
| **`nix`** | Raw Nix / devenv on the host (or thin jail) | **No** | Linux (dev focus); faster iteration / debug |
| *future* | `qemu`, `quicksand`, OCI **`container`**, … | Per backend (container = **no** RAM resume) | See roadmap — **not locked** |

- Select via **config default** and/or **CLI/API** (`--backend firecracker|nix`).
- Same agent definition and (where applicable) same guest rootfs contract; only the backend changes.
- Cross-platform MicroVM options (`qemu` / `quicksand` / …) are **deferred and unlocked** — `docs/superpowers/roadmap.md`.

## Runtime version (runtime contract)

`GET /healthz` and `rig runtime status` report `{ ok, service, version }` — **not** a capabilities list. Rig starts or recycles a background runtime when that `version` does not match this checkout (root `VERSION` → `RIG_RUNTIME_VERSION` in `rig-cli/build.rs`; the runtime reports `RIG_RELEASE_VERSION` when set, else the baked value — see `runtime_version()` in `runtime-rs/crates/rig-runtime-core/src/version.rs`). A mismatch prints `rig: background runtime version … ≠ … — restarting it`, unless sessions are running: then it keeps the old runtime and says to use `rig runtime restart`. Recycled output is reproducible (remapped paths, `gzip -n`) because the deploy gate keys the image on its bytes.

A default-branch push that changes code bumps the root `VERSION` (`set-version` runs `scripts/bump-version.ts patch`, `commit-version` pushes `chore(release): <version> [skip ci]`) and publishes the runtime binaries to the generic package `rig-runtime/<version>`. That is how already-running background runtimes get replaced, and why there is no capability negotiation.

## Memory allocator

The released runtime is a static musl binary, and musl's allocator takes one lock for the whole process. So on Linux the runtime allocates with mimalloc (`rig-runtime/src/allocator.rs`), in every build, so that tests and local runs use what ships. Freed memory goes back to the system at once (`purge_delay` 0). A glibc build of `main` has other costs than the shipped binary, so its timings say little about it (`scripts/build-runtime-musl.sh` builds what ships).

## Can the runtime run in a container?

**Yes, with limits:**

- **API / control plane only** (schedule, session metadata, auth): fine as a normal container.
- **Runtime that launches Firecracker**: needs a **privileged** (or carefully capped) container on a **KVM host**: `/dev/kvm`, NET_ADMIN (TAP), cgroup access — same as E2B-style orchestrators. Often run as a **host systemd service** or privileged DaemonSet instead of a vanilla Deployment.
- Firecracker **cannot** nest inside another Firecracker guest (no `/dev/kvm` in guest by design).

## Firecracker on Kubernetes?

Not a single “turn on Firecracker” core module. Practical paths:

1. **Our runtime on KVM nodes** (privileged pod / static pods / bare metal agents) — we own lifecycle + snapshots (preferred for durable suspend).
2. **Kata Containers (`kata-fc`)** — K8s RuntimeClass; Firecracker as VMM behind container UX; good isolation, **not** the same as our first-class snapshot API unless we integrate carefully.
3. **firecracker-containerd** — containerd → Firecracker; more plumbing, still not “stock kubelet feature.”

## Fallback: OCI containers (no memory resume)

**Roadmap (unlocked):** optional backend `container` — Docker/Podman/stock K8s pods.
Easy on clusters without KVM; **must not** claim Firecracker-style RAM suspend. See `docs/superpowers/roadmap.md`.

## Production deployment (`deploy.nix`)

- The runtime container stays `privileged = true`, so bwrap user namespaces work.
- The published session root already provides `/bin/bash`; nothing bind-mounts the runtime
  container's own bash over it. Session-root tools (find, ps, htop, grep, sed, tar,
  gzip, file, getent, vi, nano, which, clear) and CA certificates come from the `base` layer, not from runtime workarounds.
- Session create skips `nix copy` when the agent's store path is already on the runtime PVC;
  the first create after a republish (new hash) pulls.
- The turn drain plus the service drain stay below the pod's `terminationGracePeriodSeconds`
  (see Shutdown in [sessions](./sessions.md)).

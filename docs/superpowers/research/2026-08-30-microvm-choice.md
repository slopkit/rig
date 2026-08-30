# Research: which MicroVM for kit suspend/resume

Date: 2026-08-30  
**Current focus (not a forever lock):** **Firecracker** on **Linux/KVM** workers.  
Cross-platform (Win/macOS) backends are **deferred and unlocked** — see `docs/superpowers/roadmap.md`.

## Candidates

| VMM | Snapshot/restore | Agent-sandbox adoption | Nix fit | Notes |
|---|---|---|---|---|
| **Firecracker** | First-class Pause / CreateSnapshot / LoadSnapshot; diff snapshots; UFFD | **E2B**, Fly Sprites, Lambda SnapStart lineage | Via `microvm.nix` (no virtiofs/9p — bake rootfs) | **v1 focus** — Linux only |
| **Cloud Hypervisor** | Snapshot + live migration; hotplug | Kata / longer-running cloud VMs | `microvm.nix` | Unlocked escape hatch |
| **QEMU** | Mature snapshots | Everywhere, heavier | `microvm.nix` | Leading unlocked option for Win/macOS later |
| **Quicksand** (QEMU wrapper) | In-session RAM checkpoint; persistent save = disk-only | Microsoft agent sandbox API | Custom images | Unlocked for 3-OS laptops; Python API |
| **libkrun** | Snapshot emerging | Embeddable | — | Linux + Apple Silicon; no Windows |
| **gVisor** | Not a microVM | Modal-style | — | Not our suspend-whole-guest model |

## Why Firecracker for now

1. Durable memory snapshots (Postgres-in-guest stays hot across process exit).
2. Proven agent-sandbox pattern (E2B-class).
3. Supervisor API maps cleanly to pause / snapshot / load.
4. Nix-built self-contained rootfs (accept no virtiofs).

## Constraints (Firecracker)

- Relative paths + per-session working directories for drives/vsock.
- Guest wall-clock drift → post-resume hooks.
- Self-contained rootfs (agent + layer services).
- Workers = Linux/KVM; local non-Linux debug can use devenv/`kit shell` without MicroVM until a cross-platform backend is chosen.

## Explicitly not locked

Win/macOS MicroVM choice (QEMU vs Quicksand vs dual-backend vs other) — roadmap only.

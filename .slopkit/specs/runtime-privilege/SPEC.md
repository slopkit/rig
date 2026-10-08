# Scoped runtime privilege: drop `privileged = true` for the Rig runtime

Status: draft (kit::spec). Scope: stop running the Rig runtime container fully
privileged, and give it only the capabilities it needs to start bwrap sandboxes
with user namespaces and (for the devenv store work) mount overlayfs.

## Problem Statement

The Rig runtime container is deployed `privileged = true` on agentix
(`deploy.nix`, both the prod and preview components). `AGENTS.md` records why:
*"Runtime deploy must stay `privileged = true` so bwrap user namespaces work on
the relay."* That is a seccomp workaround, not an intrinsic requirement. A
privileged container gets **all capabilities, the default seccomp profile
removed, and broad device access**, and it hosts every agent session for every
enrolled project. In practice the runtime only needs to create a user namespace,
create a mount namespace, and mount a few filesystems inside those namespaces —
none of which requires host root (verified locally: bwrap + overlayfs run
unprivileged on NixOS where unprivileged user namespaces are enabled).

The cost is blast radius: a bug in the runtime, a session escape, or a
vulnerable syscall reachable from the session runs against a process with full
host capabilities. The already-planned devenv store work (a per-session
overlayfs over the shared store) leans *further* on namespaces and overlayfs,
so the privilege posture should be narrowed before or alongside it.

## Solution

Replace `privileged = true` with a least-privilege security context:

1. **Measure first.** Capture the syscalls a session start actually performs
   with `strace -f` (bwrap enter, user/mount namespace creation, overlayfs
   mount, `/proc`/`/dev` setup, pivot, etc.). Ship the resulting allowlist.
2. **securityContext:**
   - `privileged: false`
   - `allowPrivilegeEscalation: true` (namespaces need it)
   - capabilities: start from `drop: ["ALL"]`; add back the minimum. Likely
     `SYS_ADMIN` for `mount`/`unshare(CLONE_NEWNS)`; test whether any is needed
     at all given unprivileged user namespaces.
   - custom `seccompProfile` (type `Localhost`, a shipped profile) allowing
     `unshare`, `clone`/`clone3` with namespace flags, `mount`, `umount2`,
     `pivot_root`, `setns`, and the rest the trace shows; no `CAP_SYS_MODULE`,
     no host devices beyond what bwrap binds.
3. **Prefer pod user namespaces.** If the cluster supports it, set
   `hostUsers: false` so the pod already runs in a user namespace and the
   container needs even less.
4. **RuntimeClass.** Evaluate a sandboxed runtime (gVisor/Kata) — but only if it
   supports nested user namespaces and overlayfs, which most do not cleanly;
   default to the seccomp+cap approach.

Do **not** reintroduce full privileged for convenience. If a specific syscall
proves unavailable under the scoped profile on the target k3s/containerd, widen
the profile narrowly and record why.

## Delivery shape

- Size: small–medium.
- Shape: one `kit::task` after a short investigation (trace + profile), unless
  the trace surfaces multiple independent blockers, then an epic.
- Touches `deploy.nix` (both prod and preview components) and adds a shipped
  seccomp profile; no agent/layer behavior change.

## Acceptance

- The runtime pod runs with `privileged: false` and a custom seccomp profile.
- A tester/developer session on agentix still starts bwrap, enters the session
  root, and (once the devenv store work lands) mounts the per-session overlay.
- A regression check fails the deploy if the component reverts to
  `privileged = true` without an explicit, documented exception.
- The profile and the traced syscall list are recorded in the repo.

## Open questions

- Does containerd/k3s on agentix honor a `Localhost` seccomp profile per pod,
  and does it allow `clone3` with namespace flags under it?
- Is `SYS_ADMIN` needed inside the container, or does `allowPrivilegeEscalation`
  plus the userns suffice?
- Does `hostUsers: false` work on the agentix k3s version, and does it interact
  with the runtime's PVC / device needs?

## Related

- Agency devenv-layer design (`slopkit/agency`,
  `docs/superpowers/specs/2026-10-08-devenv-agent-layer-design.md`) depends on
  this: it mounts a per-session overlayfs and seeds a session store DB, which
  needs user+mount namespaces and `mount` in the session namespace.

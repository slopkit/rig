# Scoped runtime privilege: drop `privileged = true` for the Rig runtime

Status: draft (kit::spec). Scope: replace the relay component's `privileged =
true` with the smallest security context that still starts bwrap sessions,
realizes stores from the binary cache, and builds agents in-container — and make
a regression fail the pipeline instead of the first user session.

## Problem

`deploy.nix` sets `components.relay.privileged = true` (one component; the
preview namespace differs only by `PUSH_PREVIEW`, storage size, and env).
`AGENTS.md` records the reason: *"Runtime deploy must stay `privileged = true`
so bwrap user namespaces work on the relay."* That is a workaround for one
kernel check, paid for with: every capability, the seccomp filter removed, all
device nodes, `no_new_privs` off. That pod hosts every project's sessions.

What the runtime actually does with those privileges:

1. **Enters a session root with bwrap** (`bwrap_enter_args`, `bwrap.rs`): user,
   mount, and pid namespaces; `--dev`, `--proc`, `--tmpfs /tmp`; `--ro-bind` of
   the session root, binds of `$HOME` and the workdir; `--chdir`; pivot.
2. **Realizes stores on the PVC**: `nix copy` into `$RIG_DATA_DIR/store`,
   `cp --reflink=auto -a` of generator capture dests (`session_fs.rs`).
3. **Builds in-container**: `nix build <workspace>#agents-<name>` and
   `#agents-<name>-root` when a root is not substituted (`backends/nix.rs`).
4. **Binds `:80`** (`RIG_RUNTIME_PORT=80`).

Deleting `privileged = true` alone is not the fix: Kubernetes applies no seccomp
profile by default (Unconfined unless the kubelet runs with `seccompDefault`),
so an unset profile keeps seccomp wide open while the cap set silently falls
back to the k8s defaults. The posture has to be stated explicitly.

The planned devenv-store work (per-session overlayfs over the shared store, in
`slopkit/agency`) runs `mount` against a session namespace. The context chosen
here must not block it.

## Solution

Target security context (expressed through whatever the `slopkit/push` deploy
schema exposes — the keys in `deploy.nix` come from that schema, not from this
spec):

```yaml
securityContext:
  privileged: false
  allowPrivilegeEscalation: false   # see Investigation; bwrap sets no_new_privs itself
  capabilities:
    drop: ["ALL"]
    add: [...]                      # minimum proven set, table below
  seccompProfile: { type: RuntimeDefault }
  readOnlyRootFilesystem: false     # in-container nix builds write /nix/store
  runAsUser: 0                      # PVC and store ownership; rootless is a follow-up
```

`hostUsers: false` is deliberately **not** in this change (reason under
Decisions).

### Candidate capability floor (confirm by measurement, not by reading)

| Flow | Hypothesis | Why it might be needed |
|---|---|---|
| Bind `:80` | `NET_BIND_SERVICE` | uid 0 with an empty effective set cannot bind a privileged port unless the node sets `net.ipv4.ip_unprivileged_port_start=0` |
| bwrap userns, `mount`/`mknod`/pivot inside it | none | the kernel gives a new user namespace a full cap set, so every mount resolves there |
| bwrap when the node refuses unprivileged user namespaces | `SYS_ADMIN` | exactly what `privileged` buys today: `CAP_SYS_ADMIN` in the init userns bypasses `kernel.unprivileged_userns_clone=0` / the AppArmor restriction |
| runtime-side `mount` (devenv-store overlay) | `SYS_ADMIN`, unless the runtime mounts inside a user namespace it created | `mount` needs `CAP_SYS_ADMIN` in the userns that owns the mount namespace — creating one yourself avoids the cap |
| `nix copy` into `$RIG_DATA_DIR/store`, `cp -a --reflink` | none | every path is root-owned and the process is root |
| restoring `security.capability` xattrs from a NAR | `SETFCAP` | any closure containing a setcap package (e.g. `pkgs.iputils`) |
| in-container `nix build` with the build sandbox | `SETUID`, `SETGID`, `SYS_CHROOT` (maybe `CHOWN`) | nixbld users + chroot; the alternative is `sandbox = false` in the image's `nix.conf` |

This is a floor to be narrowed or widened by the trace, not a list to copy into
`deploy.nix`. A cap gets added only with the failing syscall recorded next to it.

### Investigation (inside this task, before touching `deploy.nix`)

1. **Local mirror.** Run the built runtime image with the candidate docker
   options (`--cap-drop ALL --cap-add … --security-opt seccomp=default`) over
   the shipped seccomp profile lineage, create a session, enter it, and read the
   first failure. Trace with `strace -f -e trace=unshare,clone,clone3,mount,umount2,pivot_root,setns,chroot,mknod,chown,capset` (the `nixos/nix` image has bash, so `--entrypoint` works; strace needs the image or a bind of a static strace). Record the error text bwrap prints — `format_bwrap_spawn_hint` already maps the AppArmor/userns case, so "setting up uid map: Permission denied" is a node-level finding, not a cap one.
2. **Node facts on agentix.** `sysctl kernel.unprivileged_userns_clone kernel.apparmor_restrict_unprivileged_userns user.max_user_namespaces`, the k3s/containerd version, and whether `net.ipv4.ip_unprivileged_port_start` is 0. If unprivileged user namespaces are disabled at the host, no cap set under 0 fixes bwrap without `SYS_ADMIN`; the fix is a host setting (outside this repo) and that outcome must be reported, not worked around.
3. **Preview deploy as the real check.** `deploy_review` runs this same
   `deploy.nix` on MRs. The measurable signal is the pod: unready/crash-loop if
   the runtime cannot start, plus the startup smoke (below) in the logs.

Decision ladder, highest rung first, with the reason recorded for each step
down: `drop: [ALL]` + no adds → add `NET_BIND_SERVICE` → add the sandbox
trio or set `sandbox = false` for in-container builds → add `SYS_ADMIN` (with
the node fact that forced it) → documented `privileged` exception (last resort,
needs a written reason in `deploy.nix` and `AGENTS.md`).

### Startup smoke (the durable regression gate)

`rig-runtime` runs one bwrap enter at startup — the same argv builder as a real
session, with a throwaway root/home/workdir and a trivial command — and refuses
to serve when it fails. Without it, a security-context regression is invisible
until someone creates a session: `healthz` passes, the deploy succeeds, the pod
looks healthy. Scope it to the `nix` backend (bwrap is that backend's session
boundary; a future firecracker worker needs a different gate). No HTTP contract
change, no new endpoint; the log line carries bwrap's stderr and the resolved
bwrap path.

### Regression check on the file

`rig-cli/tests/deploy_security_context.rs` (precedent: `scripts_syntax.rs` reads
repo files from a `CARGO_MANIFEST_DIR`-relative path):

- fails when `deploy.nix` grants `privileged = true` without a
  `# rig-privilege-exception: <reason>` comment on the line above it;
- pins the scoped keys the investigation settled on, with the push-schema field
  names that were confirmed to exist.

The `test` job runs in the `package` stage, so its failure stops the pipeline
before `deploy` — that is the "fails the deploy" requirement.

## Delivery shape

- **Size:** small.
- **Shape:** single-task — one `kit::task` MR.
- **Rationale:** one deploy security context plus its two guards (startup smoke,
  file check). The measurement is a step inside the task; splitting it into a
  separate trace MR would buy an extra full agent round for one afternoon of
  work. If the measurement shows the fix lives outside this repo (host sysctl,
  or a `slopkit/push` schema gap), the task reports and stops instead of landing
  a half-scoped context.

## Decisions

- **Keep uid 0, drop capabilities.** `runAsNonRoot` is out: the PVC, `rigdb.sqlite`,
  and `$RIG_DATA_DIR/store` are root-owned, and nix writes store paths as root. A
  rootless runtime needs a data migration, not a flag.
- **No custom `Localhost` seccomp profile.** A `Localhost` profile must exist on
  every node under the kubelet's seccomp root; shipping it is a node-level
  delivery problem, not a repo file. `RuntimeDefault` (containerd's default
  profile, which allows `unshare`) is the candidate; a `Localhost` profile is
  justified only if the trace names a needed syscall the default blocks, and
  then its delivery path is a `slopkit/push` concern.
- **No `hostUsers: false` in this change.** Pod user namespaces remap uid 0 to a
  high host uid, so host-root-owned files on the existing 20Gi production PVC
  (`rigdb.sqlite`, every session home, the dest store) would stop being writable
  by the runtime. It is a fresh-PVC/re-owner migration, tracked separately.
- **`readOnlyRootFilesystem: true` is not achievable** while in-container `nix build`
  writes `/nix/store`. Record it as a consequence, not a gap to fix here.
- **Firecracker workers are out of scope.** They need `/dev/kvm` and TAP
  (`NET_ADMIN`); the scoped context describes the nix-backend relay pod. The
  `AGENTS.md` fact gets rewritten to say which pod it applies to.
- **No ADR.** The posture and its reason belong in `AGENTS.md` (the existing
  learned fact) plus a research note with the measurements; the ADR set covers
  architecture, not caps.

## Acceptance

- `deploy.nix` grants no `privileged` to the relay component, and the component
  carries the scoped security context (or carries `privileged` with a
  `rig-privilege-exception:` comment and a written reason — only if the trace
  proved no scoped context works).
- `rig-cli/tests/deploy_security_context.rs` passes on the new file and fails on
  `privileged = true` without the exception comment.
- The runtime still binds `:80` and `/healthz` reports `{ ok, service, version }`
  in the scoped context.
- The startup smoke passes in the scoped context, and a session created on that
  runtime starts bwrap, enters the root, and runs a command
  (`rig shell --script`).
- A `mount` inside the session's namespace works, so the devenv-store overlay is
  not blocked: mounting a tmpfs from the session's mount namespace succeeds.
- A session create on a fresh store pulls the agent closure (`nix copy` into
  `$RIG_DATA_DIR/store`) without a capability error in the runtime log.
- The measured failures, node sysctls, chosen cap set, and the reason for each
  cap are recorded in `docs/superpowers/research/2026-10-08-runtime-privilege.md`;
  the `AGENTS.md` learned fact no longer says the runtime must stay privileged.

## Testing Decisions

Prove the deploy contract, not the YAML text.

- **Repo test** (above) for the file-level regression, running in the existing
  `test` job so a broken context cannot reach `deploy`.
- **Local mirror** for iteration speed: the e2e harness already runs the runtime
  in a throwaway container (`tests/e2e/run.sh`, `--privileged` today). Add a mode
  that swaps `--privileged` for the candidate `--cap-drop/--cap-add/--security-opt`
  set, so a developer can loop on the context without a cluster round trip. Keep
  it out of CI (needs network, Docker, minutes) and document it in
  `tests/e2e/README.md`.
- **Preview deployment** for the real thing: the `deploy_review` job deploys
  this `deploy.nix` to a fresh 5Gi namespace, which also exercises the cold-store
  path. The session-create proof on preview/production is an operator step (the
  review job's `RIG_RUNTIME_TOKEN` is generated per job and not exposed), with
  `kubectl logs` as the fallback evidence.
- Runnable Rust tests for the smoke: the bwrap argv path is already covered by
  `bwrap.rs` unit tests; add a test that the smoke uses the session argv builder
  rather than a hand-written `bwrap` invocation.

## Out of Scope

- `hostUsers: false` / rootless runtime (`runAsUser != 0`) and the PVC
  ownership migration either one needs.
- A shipped `Localhost` seccomp profile, unless the trace names a blocked syscall.
- Firecracker/KVM workers, `/dev/kvm`, TAP/NET_ADMIN, and the KVM node shape.
- gVisor/Kata RuntimeClass (nested user namespaces plus overlayfs is the reason
  the default is seccomp+caps; revisit only if the cap floor stays wide).
- The devenv-store overlayfs work itself (agency design) — this only keeps the
  door open for it.
- Any change to agent or layer behavior.

## Further Notes

- The `test` job gates `deploy` by stage order (`sync` → `package` → `deploy`);
  it runs on `deploy.nix` changes because that path is in the `.rig-code-paths`
  anchor.
- The runtime image is `nixos/nix:2.28.3` and already sets `filter-syscalls =
  false`; if the trace forces `sandbox = false` for in-container builds, say so
  in the image and in the research note, and keep the other caps dropped.
- `AGENTS.md` carries two statements to reconcile: the deploy fact and the
  "privileged RuntimeClass" note under K8s deployment. Only the first changes.
- Do not hand-bump `VERSION`; a default-branch code push bumps the patch, and
  this change does not touch the HTTP/API/attach contract.
- A session-create smoke inside the review job is possible (the job holds the
  token) but costs a cold agent pull per MR; treat it as a follow-up decision,
  not part of this task.

## Open questions

- Does the `slopkit/push` `deploy@main` component forward capability, seccomp,
  and `allowPrivilegeEscalation` fields per component today, or only
  `privileged`? If only the boolean, the extras need that schema first (a
  different repo, hence a prerequisite rather than a parallel MR).
- Is `hostUsers: false` wanted as a follow-up with a fresh preview PVC, or
  parked until the devenv-store work lands?
- Who runs the session-create proof on preview/production after the merge —
  the operator on agentix, or should a post-deploy smoke be added to the review
  job?

## Related

- Agency devenv-layer design (`slopkit/agency`,
  `docs/superpowers/specs/2026-10-08-devenv-agent-layer-design.md`): mounts a
  per-session overlayfs and seeds a session store DB, which needs user + mount
  namespaces and `mount` in the session namespace.
- `runtime-rs/crates/rig-runtime-core/src/bwrap.rs` (session enter argv),
  `backends/nix.rs` (in-container builds), `session_fs.rs` (reflink copies),
  `rig-core/src/nix/cache.rs` (`nix copy`).

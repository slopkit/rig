# Research: efficient suspend/resume of agent sandboxes

Date: 2026-08-30  
Question: Can we suspend a running agent (including Postgres in memory) and resume without rebooting the DB?

## Short answer

**Yes, if the agent and its services share one isolatable unit** (container cgroup/IPC namespace, or better a **microVM**). You checkpoint **RAM + process tree together**, not the agent PID alone. Checkpointing only the harness while Postgres keeps running (or lives outside) will **not** preserve DB shared buffers / connections the way you want—or will break on restore.

---

## Approaches

### 1. CRIU / Podman container checkpoint

Freeze a container (or process tree) to disk; restore later on same or compatible host.

**For Postgres:** must checkpoint **entire IPC namespace** (all procs sharing SysV shm / `/dev/shm`). Practical answer: put agent + Postgres (+ MCP, etc.) in **one container/pod** and `podman container checkpoint` / restore.

**Pros:** No second hypervisor; works on bare metal/VMs; Podman has first-class UX; Docker support exists but weaker.  
**Cons:** Fragile with external sockets, TCP peers, bind-mounted host `/dev/shm`, GPU, some FUSE; kernel/CRIU version coupling; cross-host restore hard; Postgres historically hit shm/unix-socket edge cases; needs privileges (`CAP_CHECKPOINT_RESTORE` / related).

### 2. MicroVM snapshot (Firecracker / Cloud Hypervisor) — strongest for “don’t reboot Postgres”

Pause guest; write memory + VM state; resume in ms–hundreds of ms. Same pattern as Lambda SnapStart, Modal, E2B-style sandboxes. Agent + Postgres + nix env all inside the guest → **one memory image includes DB cache**.

**Pros:** Clean isolation boundary; proven warm-start story; CoW fork of snapshots; can stream memory (UFFD) so resume starts before full image is local.  
**Cons:** Heavier ops (VMM, rootfs, net/TAP); wall-clock drift on resume; uniqueness (PIDs, random, leases) must be fixed post-restore; OCI/`kit` path must boot into a snapshot-capable VM, not only `docker run` on host.

### 3. “Idle warm” (not true suspend)

Leave processes running, mark session idle; maybe freeze cgroup (`freezer`) without dumping to disk.

**Pros:** Instant “resume”; trivial.  
**Cons:** Still consumes RAM; not scale-to-zero; host reboot loses everything.

### 4. App-level persistence (not memory-preserving)

Stop Postgres cleanly; WAL/data dir on volume; restart agent + DB.

**Pros:** Portable, simple.  
**Cons:** **Reboots the DB engine** — fails your requirement for buffer cache / in-memory state.

---

## Drawbacks of true memory suspend (1 & 2)

| Issue | Why it hurts |
|---|---|
| **Blob size** | Snapshot ≈ RSS of agent+DB+caches (GBs). Storage + transfer cost. |
| **Network** | Open TCP to GitLab/Slack/LLM APIs die or need `--tcp-established` + peer still there; usually **reconnect** after resume. |
| **Time** | Guest clock jumps; TLS/token expiry; lease timeouts. |
| **Identity** | Duplicate machine-id / connection ids if you fork one snapshot into N workers without re-unique. |
| **Secrets** | RAM snapshot may contain tokens — encrypt at rest, short TTL, scrub on export. |
| **Portability** | CRIU: same (or very close) kernel. Firecracker: need matching devices/paths or careful migration. |
| **Privileges / security** | Checkpoint requires elevated caps; snapshots are sensitive artifacts. |
| **Partial graphs** | External managed Postgres **cannot** be suspended with the agent — only in-sandbox Postgres can. |

---

## Recommendation for kit

- Treat **sandbox = unit of suspend** (agent harness + layer services like Postgres), not the harness PID alone.
- Prefer **microVM snapshots** when `backend=container` evolves to “secure worker”; use **Podman+CRIU** as a pragmatic Linux-host path.
- API sketch: `kit suspend <session>` / `kit resume <session>` → supervisor checkpoints sandbox; ACP session id remains; clients reattach after resume.
- Document: external SaaS DBs ≠ preserved; only **in-layer** services in the sandbox memory image.

## References

- CRIU + Postgres IPC / shm issues; Podman checkpoint docs
- Firecracker snapshot support; Lambda SnapStart; UFFD memory streaming platforms

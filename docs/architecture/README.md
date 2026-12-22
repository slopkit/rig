# Architecture

How the code works today, one subsystem per file. Accepted decisions live in
[`../adr/`](../adr/README.md); design drafts, plans and research in
[`../superpowers/`](../superpowers/); the glossary in [`../../CONTEXT.md`](../../CONTEXT.md).
When a change makes a statement here false, fix it in the same change.

| File | Covers |
|---|---|
| [`sessions.md`](./sessions.md) | Session records, context and env, aging, transcript stream, session filesystem, workdirs, shell/attach/exec, dev env, turn delivery and restarts, TTY surfaces |
| [`auth-and-runners.md`](./auth-and-runners.md) | Token model, JWTs and secret bags, device login, connect tickets, session ownership, runner identity and book, SSH runners |
| [`terminal-runs.md`](./terminal-runs.md) | `rig run`, `rig logs`, `rig session prompt`, closure push, remote workdir sync |
| [`acp.md`](./acp.md) | `rig acp`: the editor proxy, agents as models, load/list/pin, remote file sync |
| [`images-and-registries.md`](./images-and-registries.md) | Image refs and addresses, S3 repos and cards, digests, image files, OCI registries, session overlays and forks, publish caching, `repo.slopkit.dev` |
| [`layers.md`](./layers.md) | Layer composition: skills, models, harness modules (OpenCode, Codex), sandbox, files, hooks payloads, capabilities, secrets, secret guard, triggers |
| [`runtime-deployment.md`](./runtime-deployment.md) | Backends, the runtime version contract, Firecracker/Kubernetes options, production deploy constraints |

Rig boxes are described in the
[box spec](../superpowers/specs/2026-12-19-rig-box-design.md) ("As implemented" sections).

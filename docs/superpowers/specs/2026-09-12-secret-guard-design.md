# Design: secret-guard layer

**Status:** Accepted
**Date:** 2026-09-12
**Related:** [harness stacks](../research/2026-09-12-secret-guard-harness-stacks.md), root [`AGENTS.md`](../../../AGENTS.md)

## Problem

SecretSpec values are injected into every session process with `bwrap --setenv`. The model can `printenv`, paste a token into a tool result, or echo it into logs.

## Decision

An opt-in **`secret-guard` layer** wraps session processes with `LD_PRELOAD`. The runtime holds a real↔fake map. Guest env is fakes unless the process id is on the privileged list.

## Nix catalog

Layers declare secrets in Nix. The engine submodule has `description`, `required`, and `default` only. The `secret-guard` layer extends `secrets.*.secret` (default false).

Materialize generates `secrets/<layer>.secretspec.toml` plus an agent `extends` file for the SecretSpec SDK. Repo-root `secretspec.toml` stays handwritten (`scopes.s3`). Layer and agent `secretspec.toml` files in git go away.

Pulled agents read `secretGuard.json` from session home:

```json
{
  "enabled": true,
  "protect": ["GITLAB_TOKEN", "DEEPSEEK_API_KEY"],
  "privileged": ["harness:opencode", "harness:claude"]
}
```

## Privileged list

One list on the `secret-guard` layer (`agent.layers."secret-guard".privileged`). Other layers and agents append (`listOf` merge). `lib.mkForce` replaces.

Ids: `harness:<name>`, `service:<name>`, `mcp:<name>`.

Default: `harness:opencode`, `harness:claude` (Bun `--compile`, static BoringSSL). Flue is not listed.

Only processes whose TLS the wrap cannot reach belong here (static BoringSSL, Go, rustls). Node MCP servers (`npx`) stay off the list: they link `libssl` dynamically, so exec/stdio/`SSL_write` covers them.

A privileged process gets real values for every `secret = true` name. Children still go through exec and fd 1/2 wrap.

## Wrap

`LD_PRELOAD` of a glibc `.so` on every spawn when `enabled` is true.

- `execve` / `posix_spawn`: argv fake→real, child secret env real, fd 1/2 piped real→fake
- `SSL_write` / `SSL_write_ex`: in-place fake→real (same-length fakes)
- `send` / `write` on non-stdio fds: fake→real only
- Never real→fake on the network path

Map stays in runtime memory. Guest gets a unix socket, not a map file.

`rig shell --raw-secrets` is real env, no preload. Attach stays wrapped.

## v1 claims

See the harness-stacks research note. Flue is full wrap. OpenCode and Claude Code are privileged by default. No MITM proxy, no Go/Bun daemon HTTPS swap, no file scan, no ssh-agent.

## Out of scope

File scan-on-write, host seccomp, Firecracker vsock, TLS MITM, HTTP/3, faking CLI S3 credentials.

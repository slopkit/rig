# Research: harness stacks vs secretGuard v1

Date: 2026-09-12
Purpose: Which coding harnesses the LD_PRELOAD wrap (libc exec + `SSL_write` on shared OpenSSL, fd 1/2) can actually protect. v1 ships that wrap only.

secretGuard design: plan `secret_guard_layer` (2026-09-12). Language limits: same plan, section 4.

## How to read the columns

- **Model HTTPS.** Can the wrap swap a fake API key in the harness’s own TLS to the provider? Needs dynamically linked OpenSSL (or GnuTLS). Bun’s static BoringSSL, Go `crypto/tls`, rustls, and Chromium do not call `libssl.so`.
- **Tool exec.** Can the wrap inject real env/argv when the harness spawns bash/`glab`? Needs the parent to call libc `execve`/`posix_spawn`. Typical for Node, Python, and (likely) Bun, which still uses glibc for spawn. A Go parent uses `syscall.Exec` and skips libc.
- **Stdio.** fd 1/2 pipe on those execs. Independent of TLS.

**Full** = all three. **Partial** = tools + stdio only; the harness process must keep real `apiKeyEnv` (or the model call 401s). **None** = daemon HTTPS and often spawn both miss the `.so`.

## Rig v1 harnesses

Materialize applies `opencode`, `claude`, and `flue` ([`modules/harness/default.nix`](../../modules/harness/default.nix)). Those are the only adapters that exist today.

| Harness | Stack (as we run it) | Model HTTPS | Tool exec | secretGuard v1 |
|---|---|---|---|---|
| **Flue** | `nodejs_26` exec of `server.mjs` ([`layers/flue/default.nix`](../../layers/flue/default.nix)) | Yes (`libssl`) | Yes | **Full** |
| **OpenCode** | nixpkgs `opencode`: `bun …/script/build.ts --single` → one binary ([nixpkgs `package.nix`](https://github.com/NixOS/nixpkgs/blob/nixos-unstable/pkgs/by-name/op/opencode/package.nix) v1.18.29) | No (Bun + static BoringSSL) | Likely (glibc spawn) | **Partial** |
| **Claude Code** | Native install / npm optional deps: Bun `--compile` binary. Does not invoke Node at runtime ([install docs](https://code.claude.com/docs/en/install)). Bun’s own site: Claude Code ships as a Bun single-file executable. | No | Likely | **Partial** |

v1 rule: **one list on the `secret-guard` layer.** Other layers and agents change it (listOf concatenates; `lib.mkForce` replaces).

```nix
# layers/secret-guard/default.nix
agent.layers."secret-guard".privileged = [ "harness:opencode" "harness:claude" ];

# another layer — only where the wrap cannot carry the fakes
agent.layers."secret-guard".privileged = [ "mcp:someGoServer" ];

# agent
agent.layers."secret-guard".privileged = lib.mkForce [ "harness:opencode" ];
```

Ids: `harness:<name>`, `service:<name>`, `mcp:<name>`. Materialize unique-sorts into `secretGuard.json` and sets `privileged` on `harness.json` / `services.json` / `mcp.json`. A privileged process gets real `secret = true` env. Children still go through exec/stdio wrap. Flue is not on the default list. Codex later: append `"harness:codex"`.

MCP servers spawned as Node (`npx` / `node`) stay unprivileged: they dynamically link `libssl`, so the `SSL_write` wrap replaces the fake token on the wire. That covers the GitLab and GitHub MCP servers in this repo, which declare no privileged id.

## Popular harnesses (not all in rig)

| Harness | Stack | Rig adapter | secretGuard v1 |
|---|---|---|---|
| **Gemini CLI** | TypeScript, `engines.node >= 20`, `node scripts/start.js` / `bundle/gemini.js` ([`google-gemini/gemini-cli` package.json](https://github.com/google-gemini/gemini-cli/blob/main/package.json)). Also has Node SEA (`build:binary`, `test:sea-launch`). Node SEA still typically uses shared OpenSSL. | Not in rig | Would be **full** if run as `node`, not a Bun compile |
| **Aider** | Python ([Aider-AI/aider](https://github.com/Aider-AI/aider)) | Not in rig | Would be **full** (`_ssl` → `libssl`) |
| **Pi** | TypeScript npm (`@earendil-works/pi-coding-agent`); RPC for non-Node. Separate Rust port exists. Rig roadmap: Pi extensions. | Deferred | Node: **full**. Rust port: **none** for HTTPS |
| **Amp** | Bun single-file executable as of 2026-05 ([ampcode.com/news/npm-package-changes](https://ampcode.com/news/npm-package-changes)) | Not in rig | **Partial** (same as OpenCode) |
| **Codex CLI** | Rust (`openai/codex` `codex-rs`). HTTP via reqwest; rustls and/or native-tls ([issue #6874](https://github.com/openai/codex/issues/6874), [PR #38436](https://github.com/openai/codex/pull/38436)). Linux musl release binaries. | Deferred | **None** for HTTPS. Spawn: Go-like (no libc exec). Tools only if they `fork` via libc (unusual) |
| **Goose** | Rust native CLI/desktop ([aaif-goose/goose](https://github.com/aaif-goose/goose/)) | Not in rig | **None** for HTTPS |
| **Cursor** | VS Code fork / Electron. TLS is Chromium (static BoringSSL). Agent sidecar stack is not a public libc/`libssl` contract. | Deferred | **None** for the IDE process. A Node sidecar, if any, would be **full** for that process only |
| **Windsurf Cascade** | VS Code fork / Electron | Deferred | **None** for the IDE process |
| **VS Code agents / Cline** | Extension host is Node (`libssl`). UI is Electron. | Deferred | Extension-host HTTPS: likely **full**. Electron: **none** |
| **Amazon Q Developer CLI** | Rust (industry comparisons; not first-party confirmed here) | Not in rig | Treat as **none** until a first-party TLS crate is pinned |

## What v1 will claim

Support means: with `secret-guard` on the stack, in a `nix` backend session:

1. **Flue sessions: full** unless someone appends `service:flue`. Fake env; `SSL_write` and exec wrap restore reals on the wire and in children.
2. **OpenCode / Claude Code: on the default privileged list.** Real secret env in the harness process; tools and stdout still wrapped. Agent `mkForce` can take them off.
3. **No claim** for Cursor, Windsurf, Codex, Goose, Amp-as-Bun, or any Go MCP HTTPS until a network MITM exists. When those adapters land, append `harness:codex` (etc.) or `mcp:<name>`.
3. **No claim** for Cursor, Windsurf, Codex, Goose, Amp-as-Bun, or any Go MCP’s own HTTPS until a network MITM / transparent proxy exists (out of scope).

Do not grow the `.so` with Bun/Go uprobes. Those break on compiler upgrades. The language-agnostic wrap remains a later TLS proxy.

## Sources

- Nixpkgs OpenCode: `pkgs/by-name/op/opencode/package.nix` on `nixos-unstable` (fetched 2026-09-12), `bun --bun ./script/build.ts --single`.
- OpenCode upstream: [anomalyco/opencode](https://github.com/anomalyco/opencode); Desktop sidecar vs CLI Bun vs Node: [issue #25880](https://github.com/anomalyco/opencode/issues/25880).
- Claude Code install: [code.claude.com/docs/en/install](https://code.claude.com/docs/en/install) (npm installs the same native binary; it does not invoke Node).
- Bun compile: [bun.com](https://bun.com/) (Claude Code as Bun executable).
- Flue: this repo `layers/flue/default.nix` (`exec ${nodejs}/bin/node …/server.mjs`).
- Gemini CLI: [package.json](https://github.com/google-gemini/gemini-cli/blob/main/package.json) on `main` (2026-09-08 nightly in the fetch).
- Codex: [openai/codex](https://github.com/openai/codex) `codex-rs`; rustls notes in [#6874](https://github.com/openai/codex/issues/6874).
- Goose: [aaif-goose/goose](https://github.com/aaif-goose/goose/) README (Rust).
- Amp: [npm-package-changes](https://ampcode.com/news/npm-package-changes) (Bun compile).
- Pi: [pi.dev](https://pi.dev/), [@earendil-works/pi-coding-agent](https://www.npmjs.com/package/@earendil-works/pi-coding-agent).
- Aider: [Aider-AI/aider](https://github.com/Aider-AI/aider).
- Rig harness list: [`docs/superpowers/roadmap.md`](../roadmap.md) (Cursor, VS Code, Windsurf, Pi, Codex deferred).

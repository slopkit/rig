# ADR: A rig runner doubles as a T3 Code remote environment

**Status:** Accepted; amended 2026-12-19 (rule 1: loopback HTTP and a token file instead of the admin Unix socket; then T3's scoped token); amended 2026-12-23 (the hosted runtime becomes an environment too, rules 6 to 9); amended 2026-12-27 (rules 6 and 8 follow the [personal homes ADR](./2026-12-27-personal-homes-adr.md); T3 is an add-on of a box)
**Date:** 2026-12-19
**Deciders:** SlopKit maintainers
**Related:** [Agents as ACP models ADR](./2026-12-19-agents-as-acp-models-adr.md), [JWT tokens and secret bags ADR](./2026-12-19-jwt-tokens-secret-bags-adr.md), [Editor ACP proxy ADR](./2026-10-31-editor-acp-proxy-adr.md), specs: [rig box](../superpowers/specs/2026-12-19-rig-box-design.md), [agents as models](../superpowers/specs/2026-12-19-acp-agents-as-models-design.md), [T3 session lifecycle](../superpowers/specs/2026-12-19-t3-session-lifecycle-design.md), [Claude Code and Codex layers](../superpowers/specs/2026-12-19-claude-code-codex-layers-design.md), [token secret bags](../superpowers/specs/2026-12-19-token-secret-bags-design.md)

## Context

T3 Code's remote environment is one `t3 serve` process on another machine. That
process owns the projects, git worktrees, terminals, provider sessions and
browser previews. Clients (desktop, the hosted web app at `app.t3.codes`,
mobile) only render and send RPCs. They reach a server through a pairing code
over a direct URL or Tailscale, the desktop SSH launcher (system `ssh`, exec
channels, an `-L` forward), or T3 Connect (a Cloudflare tunnel plus account
discovery). T3 has no hook for provisioning environments on demand and no plugin
system for "Add environment" sources.

Rig already reaches T3 as a provider: T3 launches `rig acp` as a Local ACP
command, one thread is one ACP session is one rig session. What is missing is a
remote box where T3 runs next to a rig runtime, and a way to pick a rig agent per
thread without configuring one provider per agent.

Goals, in order: a reproducible dev box whose toolchains come from rig layers,
and remote compute on a laptop runner or a VPS. Isolation from agents with full
access is a later goal; the runtime has no network namespace and `writeAllow` is
advisory, so this ADR does not claim it. The hosted `rig-runtime.slopkit.dev` pod
(single tenant, privileged) was out of scope until the 2026-12-23 amendment below.

## Decision

A **rig box** is a Linux host that runs `rig-runtime` and `t3 serve` side by
side, as the same user. T3 runs on the host, not inside a rig session. Every T3
thread on that box uses the single "Rig" provider, whose models are the box's
agents, and every thread is its own rig session whose workdir is the T3
worktree, bound at the same path with no sync.

Supporting decisions:

1. **T3 is unchanged.** Everything rig needs from T3 already exists: Local ACP
   commands, dynamic model lists from ACP config options, `session/load`,
   `session/close`, the SSH launcher, Connect, server-side Chromium previews.
2. **Spawning is implicit.** Picking an agent in a new thread's model picker
   creates the session. Nobody runs `rig` by hand to start work.
3. **One box, one user.** Harness credentials are runner-level secrets
   (secretspec on the box). Per-user secrets travel with tokens; see the JWT
   tokens and secret bags ADR.
4. **Reachability uses T3's own routes.** The desktop SSH launcher over the
   host's sshd, one hostname behind Caddy with ACME HTTP-01, or `t3 connect
   --for <email>`. No rig proxy fronts T3.
5. **No preview proxy.** T3 streams previews from the host's headless Chromium
   to web and mobile and tunnels them for desktop. Sessions share the host
   network, so dev servers started inside a session are host loopback ports.
6. **Rig seeds the T3 provider on the box.** The box installer upserts
   `providerInstances.rig` into T3's `settings.json` after checking the pinned
   T3 version and the `acpRegistry` driver's config shape, and prints the wizard
   rows when the check fails. On a user's own machine rig still only prints the
   rows (editor ACP proxy ADR, alternative 6): rig owns the box's T3, not the
   laptop's.
7. **Two installers, built in parallel.** A NixOS module `services.rig-box`
   and `rig box setup` for other Linux hosts. *Amended 2026-12-27:* both set up
   the runtime; T3 Code is the `t3-env` add-on (`--with t3-env`,
   `nixosModules.rig-box-t3-env`), whose steps live in `layers/t3-env/box/`.

## Normative rules

1. A box's T3 server and runtime run as the same unprivileged user. The
   runtime listens in plain HTTP on loopback port 7443 (`RIG_RUNTIME_PLAIN=1`),
   with its administrative token generated once into
   `~/.config/rig/box-runtime-token` (64 hex characters, mode 0600) and read
   at start, never written into a unit. T3's server carries `RIG_RUNTIME_URL`
   and `RIG_RUNTIME_TOKEN` in its environment, so every `rig acp` it starts
   for a thread uses the box runtime and never starts one of its own;
   `~/.config/rig/runtime.json` names the same URL and token for `rig` in a
   shell. Both installers (`services.rig-box`, `rig box setup`) follow this
   convention. *Amended:* the first version said `rig acp` reaches the runtime
   through the admin Unix socket with no token configured; `rig acp` speaks
   HTTP/WebSocket to a URL, the socket is only bridged by `rig runner
   dial-stdio`, and the token file keeps the same trust boundary (owning the
   account is the credential) without a new transport.
   *Amended again (T3's scoped token):* the administrative token moved to
   `~/.config/rig/box-admin-token` and stays with the runtime unit and
   `runtime.json` (the box owner's shell). `~/.config/rig/box-runtime-token`
   holds a JWT the installer mints after the runtime starts (`acp`,
   `session:create`, `upload`, no agent list, label `t3 on <host>`), and
   that JWT is what T3's server carries as `RIG_RUNTIME_TOKEN`. The
   installer keeps it while the runtime accepts it and otherwise mints a
   replacement that takes over the old token's sessions, so T3's threads
   keep loading. Details: [rig box spec, T3's scoped token](../superpowers/specs/2026-12-19-rig-box-design.md#t3s-scoped-token).
2. A session's workdir on a box is the T3 worktree, `host` kind, at the same
   path. Rig never syncs, copies or deletes a T3 worktree.
3. Any future network isolation of sessions must keep session loopback ports
   reachable from the host, or T3 previews break.
4. Rig seeds T3 settings only on hosts whose T3 version rig pinned. Anywhere
   else it prints configuration.
5. T3 changes are wishes, not dependencies: a per-provider terminal command and
   an "Add environment → Rig" source. Nothing in this design waits on them.
6. *Amended 2026-12-23:* the hosted runtime is an environment as well
   ([hosted T3 environment spec](../superpowers/specs/2026-12-23-hosted-t3-environment-design.md)).
   T3 runs in the runtime pod, inside a sandboxed `t3-env` home session per
   token holder, reached by T3 desktop's SSH launcher as user `t3` (port 2222 on
   the hosted runtime). *Amended 2026-12-27:* the runtime knows personal homes, not
   T3; `RIG_HOME_LOGINS` names the login and the agent.
   A home session is the token's own: its name derives from the owner id and
   `Token::reaches_session` alone decides who enters it.
7. On a shared runner a forward reaches only ports the addressed session
   listens on, and a `host` workdir needs the administrative token or a
   mapping from the caller's own home session. Rule 3's loopback promise holds
   within a session, not across sessions.
8. The runner keeps one T3 server per version, unpacked from T3's release
   archive by the runtime after checking T3's `SHA256SUMS`, bound read-only
   into home sessions, and fetched only when a launch needs a version the
   cache lacks. *Amended 2026-12-27:* the cache serves any artifact a home's layer
   declares, and the home asks for the version.
9. Rig never runs T3 for a holder outside that holder's home session, and a
   home's runtime credential delegates to its owner: it reaches only what the
   owner reaches.

## Alternatives considered

1. **T3 inside a rig session** (the session is the environment). Gives a T3
   server built by rig layers. Rejected for now: T3 sends host paths as `cwd`,
   so the control session needs data directories mapped to identical host
   paths, plus the runtime socket and token inside the sandbox. Kept as a later
   track ("T3 box as a rig agent").
2. **Rig implements T3's `/ws` RPC.** Rejected: a large protocol surface, tied
   to T3's version, and it duplicates worktrees, terminals and previews.
3. **One environment per thread.** Rejected: T3 projects and worktrees live
   inside an environment, Connect caps hosts (3 on the free plan), and moving
   work between environments is a git-bundle handoff of at most 50 MB.
4. **A per-session HTTP proxy** (`<port>.<session>.<domain>`) for T3 and for
   previews. Rejected: T3 drops URL paths, so it would need wildcard DNS and
   TLS, and T3 already covers previews for every client.

## Consequences

**Positive**

- T3 desktop, web and mobile drive rig agents on a box with no T3 change.
- Each thread gets its agent's layers, skills and sandbox; T3 keeps git,
  worktrees, diffs and previews.
- No file sync on a box: the agent writes the worktree T3 shows.

**Negative**

- The thread terminal is a host shell, not the agent's sandbox. `rig shell .`
  enters the session when the user needs the agent's toolchain.
- T3 and rig versions move independently; the box pins T3 and the seeding is
  version-guarded.
- No isolation guarantee until the isolation track lands.
- Previews rely on the shared host network; network namespaces will need a
  loopback bridge.

## Future work

- Isolation: network namespaces with loopback forwarding, Landlock, no
  privileged pod.
- Protection from the runner operator is only possible with confidential VMs
  (AMD SEV-SNP or Intel TDX under Cloud Hypervisor or QEMU) and remote
  attestation before secrets are released. An egress proxy that injects
  credentials, on top of the existing `secret-guard` layer, would keep values
  away from agents but not from the runtime.
- T3 inside a rig session (alternative 1).

# ADR: Personal homes are a runtime feature that layers declare

**Status:** Accepted
**Date:** 2026-12-27
**Deciders:** SlopKit maintainers
**Related:** [T3 Code box ADR](./2026-12-19-t3-code-box-adr.md) (amended by this one), specs: [T3 session view](../superpowers/specs/2026-12-27-t3-session-view-design.md), [hosted T3 environment](../superpowers/specs/2026-12-23-hosted-t3-environment-design.md)

## Context

T3 Code reaches the hosted runtime over SSH and lands in one persistent session
per token holder. The first version built that into the runtime by name: an SSH
user `t3`, an agent `t3-env`, a reader for T3's launch script, a cache for T3's
releases. Rig is meant to know nothing about T3, and another program that wants a
home on a runner would have needed the same code again.

A layer runs inside a session. Something has to exist before the first session
does, and some of what a home needs (a token, a mount, a shared download) only
the runtime can give.

## Decision

The runtime has **personal homes**. A layer declares what its homes need, the
runner's operator says which agents may be homes, and the runtime carries the
declarations out. There is no new kind of layer and no layer code in the runtime.

## Rules

1. **The operator opens a login.** `RIG_HOME_LOGINS` (`t3=t3-env;…`) maps an SSH
   login name to an agent. Logging in with that name opens the caller's own home,
   created on the first login. Without the variable no login name is special.
2. **An image cannot make itself a home.** Images are public and anyone can build
   one, so a declaration counts only in a session whose agent is exactly the mapped
   value. An image of the same name from elsewhere gets nothing.
   So map a name, not a digest: under a new digest the homes made with the old one
   are no homes any more, and their logins are refused until they are deleted.
3. **Declarations are data.** `home` in a layer or agent
   (`modules/agent/home.nix`) reaches `runtime.json`. The runtime reads it from the
   image in the store, never from the home, which its processes can write.
   - `runtimeAccess`: entries get `RIG_RUNTIME_URL` and `RIG_RUNTIME_TOKEN`, the
     home token, which delegates to the owner and mints nothing.
   - `workspace`: the owner's other sessions may work in a directory of the home.
   - `artifacts`: releases the runtime downloads once for every home.
   - `sessionView`: the workdirs of the sessions the owner reaches, at `~/sessions`.
   - `service`: one command the runtime keeps running in a home that is used.
4. **One owner, one home per login.** The name is the login and 12 hex characters
   of the owner id's SHA-256. `Token::reaches_session` alone decides who enters, and
   what the home token lists, reads, prompts, deletes and sees in `~/sessions`. The
   administrator's home reaches the tenants in `RIG_ADMIN_HOME_TENANTS`, which the
   operator lists; without it, only what the home created. Names of that shape are
   reserved: only a home login creates a session with one, and it enters a session
   only when that is its token's own home. A token that replaces the owner's gets
   the home, under its own name.
5. **A home asks, the runtime fetches.** `POST /v1/homes/artifacts/<name>` with the
   home's own token names a version. The runtime takes the URLs from the image,
   checks the archive against the release's checksum list, and shows it read-only
   below `/run/rig/artifacts/<name>`. No session writes to the cache, and it holds a
   limited number of versions.
6. **A home follows its agent's image.** It lives for months, so a login starts it
   over in place when the image changed and nothing runs in it. Files, workdir,
   name and tokens stay; the per-session Nix overlay goes.
7. **A view shares files, not trust.** Each session keeps its own user; the mount
   translates owners. A workdir can hold anything its session wrote, so a program in
   the home that acts on file contents (git, forge CLIs) must sandbox itself.
8. **A service lives as long as somebody uses the home.** Use is an SSH connection.
   The runtime starts the service with the first login and after its own restart, and
   stops the whole home when nobody connected for the declared time.
9. **What a program needs beyond that is its layer's business.** Finding the
   version T3's launcher wants, linking it where T3 looks and seeding T3's settings
   are scripts in `layers/t3-env`.

## Alternatives considered

1. **A "server extension" layer kind**, code that runs as part of the runtime.
   Rejected: it would run outside the sandbox for every tenant. Nothing here needs
   it. It gets its own ADR if something ever does.
2. **An allow-list in the image** (the agent says it may be a home). Rejected:
   rule 2.
3. **The runtime reads the client's launch script** to learn the version, as
   before. Rejected: it ties the runtime to one client's text.
4. **Each home downloads for itself.** Rejected: T3's release is about 520 MB
   unpacked, per version and per holder.

## Consequences

- A runner without `RIG_HOME_LOGINS` has no T3 behaviour at all. The hosted runner
  sets `t3=t3-env`; existing homes keep their names and files.
- `RIG_T3_AGENT` and `RIG_T3_RELEASE_BASES` are gone.
- A version of T3 is fetched by a `t3` command that T3's launcher happens to try
  first. If T3 stops doing that, the launcher downloads the release into the home
  as on any other host: slower, still working.

# ADR: Universal addresses, OCI images, and encrypted session overlays

**Status:** Accepted
**Date:** 2026-11-29
**Deciders:** SlopKit maintainers
**Related:** [Design](../superpowers/specs/2026-11-29-run-export-overlays-design.md), [Plan](../superpowers/plans/2026-11-29-run-export-overlays.md), [Flake architecture ADR](./2026-08-30-flake-architecture-adr.md)

## Context

Running an agent took three commands. Refs were tag-only (`name@tag`), and a session was
tied to its image only by that tag and a store path. Images existed only behind an S3 Nix
binary cache: no single-file export, no OCI, no offline run. Sessions could not be
exported or moved. Remote runtimes were a token book; a local build could not reach one,
and nothing streamed to the terminal.

We need four things:

- one identifier that names a registry, an image, a tag, a digest, a runner and a
  session;
- a single-file image format that keeps Nix's per-store-path deduplication;
- a portable session state that applies on top of an image without containing it;
- remote runners reachable over HTTPS and SSH.

## Decision

1. **Addresses.**
   - People type a JID-style short form: `[registry/]name[:tag][#sha256:…][@runner][/session]`.
   - rig stores and prints an AT-URI-style canonical form:
     `rig://<did|handle>/<agents|layers|sessions>/…`.
   - `@` stops being a tag separator; tags use `:`.
   - Cards move to `name/tags/<tag>` and `name/digests/sha256-…`.
2. **Image identity is the OCI manifest digest.** That manifest carries one
   deterministic tar layer per Nix store path, with `storePath`, `narHash`, `narSize`
   and `references` annotations.
   - Import skips paths already valid in the store and verifies the NAR hash of
     everything else.
   - Registries deduplicate by blob digest.
   - `--runnable` adds a grouped manifest that Docker and podman can run.
   - OCI becomes the primary publish transport; the S3 binary cache stays.
3. **Session overlays** are OCI artifacts whose `subject` is the base image manifest.
   - They hold the home diff against the base, the transcript and logs, the session
     record, agent-installed store paths and the full workdir.
   - They are age-encrypted as a whole, by default to the user's SSH keys.
   - Running an overlay forks; `rig session move` is the explicit move.
   - The base is resolved by digest on demand.
4. **Runners.**
   - A runner has one ed25519 key that is its `did:key`, its SSH host key and its age
     recipient. It is discovered through `/.well-known/rig` and DNS `_rig` TXT, and
     pinned trust-on-first-use.
   - Transports: HTTPS, SSH through the host's sshd (`rig runner dial-stdio`), or the
     runner's built-in SSH server (API tunnel, session TTY and shell, sftp).
   - Local builds reach a runner by pushing only the store paths it lacks.
5. **Terminal surface.** A layer declares its interactive surface as `tty`, and the
   runtime stays harness-blind.
6. **Workspace dev environments** are evaluated by the runtime in an isolated eval
   sandbox, cached per lock hash, and win over the agent environment. Agent processes are
   started by absolute store path so they cannot be shadowed.

## Consequences

- No compatibility shims. Every published image is republished under the new card layout
  with digests, and `name@tag` refs stop parsing.
- The release version moves to **0.5.0**, because the address grammar, the card layout
  and the runtime API (store push, images by digest, `.well-known`, the SSH server) all
  change.
- Nix stays the source of truth. The OCI files are a lossless encoding of the store
  paths a Nix build produced, not a second build system: the CLI writes and reads tars
  of store paths and never composes or merges anything.
- Encrypted overlays do not deduplicate in registries; deduplication on import still
  works.
- New dependencies: `age` (the rage crate), `russh`, and an OCI layout and distribution
  client (`oci-client`, or a small in-repo client).

## Alternatives considered

- **Docker contexts, kubectl contexts, git remotes, scp-style `prod:name`, Matrix sigils,
  Spotify-style URNs** for addressing. They were rejected for hidden global state, for a
  clash with `host:port`, or because the shell treats the sigils specially or humans
  cannot type them.
- **NAR blobs as the OCI media type.** Rejected: rig and Nix could read them, but no
  OCI tooling could.
- **Grouped tar layers only (nix2container).** Rejected: grouping breaks exact
  deduplication.
- **Overlays that encrypt secrets only.** Rejected: transcripts and code are sensitive
  too.
- **A `did:web` runner identity.** Rejected: it does not survive a host move.

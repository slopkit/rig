# Design: one-command runs, portable images, session overlays, remote runners

**Status:** Draft (agreed in a design interview, 2026-11-29)
**Date:** 2026-11-29
**ADR:** [Universal addresses and OCI images](../../adr/2026-11-29-universal-address-oci-images-adr.md)
**Plan:** [Implementation plan](../plans/2026-11-29-run-export-overlays.md)
**Release:** 0.5.0. The address grammar, card layout and runtime API change, so this is a minor bump.

## Goal

Running an agent is a single command that takes a name, a URL or a file. An agent image
exports to one OCI file that keeps Nix deduplication. A session exports to an *overlay*
that applies on top of its base image, without containing that image, and moves between
machines. All of it works the same on a local runtime and on remote runners, over HTTPS
or SSH, and streams to the terminal.

Primary users: a solo developer on a laptop, with CI kept at the same level. Teams and
fleet operators build on the same primitives later.

## 1. UX audit: what is wrong today

Each finding was traced to code by the capability mapping (file references are to
`rig-cli/` and `runtime-rs/` at 0.4.291).

**Running an agent**

- There is no `rig run`. A user runs `rig pull`, then `rig session create --agent X`, then
  `rig attach X` or opens the printed URL. `session create` never attaches
  (`cli/commands/session.rs:200-334`).
- A bare `deepwriter` fails in `session create` with `pulled agent not found` unless it
  was pulled first, but `rig pull deepwriter` resolves it fine
  (`rig-core/src/session/agent.rs:44-78` vs `registry/pull.rs:137`). The agent card
  nonetheless tells users to run `rig session create --agent {name}`
  (`registry/card_build.rs:208`).
- A local agent directory or flake ref is not accepted as `--agent`. Catalog agents are
  built from the runtime process's cwd, which is wherever it was first auto-started
  (`rig-runtime/src/main.rs:77`), not the user's project.
- With no `--workdir-*` flag the session gets no workdir, so every README example passes
  `--workdir-host "$PWD"`.

**Seeing what an agent does**

- No CLI command streams a turn. `/v1/sessions/:id/logs/ws` exists but only the web page
  reads it. There is no `logs -f` and no way to prompt an existing session from the CLI.
- `rig attach` shows only the Process stream for HTTP and ACP harnesses, needs a TTY, and
  falls back to JSON plus a hint (`runtime/attach.rs:56-59`).

**Inconsistency and documentation drift**

- Help and error text name `rig runtime use` (`args.rs:153,175`, `endpoint.rs:85-88`),
  which does not exist. The real commands are `runtime login` and `runtime switch`.
- `--runtime` takes a saved name on `session` and `acp` but only a URL on `attach` and
  `shell` (`commands/attach.rs:14-19`). `attach` does not auto-start the runtime while
  `shell` and `session` do.
- `root.rs:40` says `rig new workspace` (it is `rig workspace new`). The card suggests
  `rig shell {agent}` where a session is expected (`card_build.rs:212`). The README still
  describes the retired Bun CLI (`bun run rig -- list-layers`, `rig add`, `rig push`).
- Output exposes internals: `pulled … storePath=… cache=…`, `rig: session <name>
  <progress>` lines.

**Images and sessions**

- An image is a root store path, a home store path and a `card.json` behind an S3 Nix
  binary cache. There is no export or import, no OCI support, and no digest-pinned ref:
  identity is the tag or the store path, and agent cards carry no `narHash`.
- The runtime always fetches the card over the network on create
  (`backends/nix.rs:90-122`), so an image that is already local cannot run offline.
- There is no session export, fork, snapshot or move. A session links to its image only
  through the ref string and the root store path. The home store path is not recorded,
  and a re-pull rewrites the tag mapping in `images`.
- Create-time `env` (per-session secrets) is stored in plaintext in `record_json`.

**Remote**

- Each runtime is one standalone server. The CLI knows runtimes only as a JSON book
  (`~/.config/rig/runtimes.json`) with a `current` entry.
- A locally built agent cannot reach a remote runtime. No route accepts store paths, so the
  user has to publish to a registry the runtime is configured to read.
- Workdir sync (Autobahn over `/exec/ws`) exists only inside `rig acp`.
- The Firecracker backend is a stub; this design does not depend on it.

## 2. Universal address

One identifier names a repository, an image, a tag, a digest, a runner and a session.
People type the **short form** (modeled on XMPP JIDs, where a session is an instance of
an agent the way a resource is an instance of an account). rig stores and prints the
**canonical form** (modeled on AT Protocol URIs), so a link or an overlay still resolves
after a runner moves host.

### Short form

```
[REGISTRY/]NAME[:TAG][#sha256:DIGEST][@RUNNER][/SESSION]
@RUNNER/SESSION
./path/to/file.rig  |  /abs/file.rig
```

| Example | Meaning |
|---|---|
| `deepwriter` | the default repo, `:latest`, on the default runner |
| `deepwriter:v2` | tag `v2` |
| `ghcr.io/acme/deepwriter:v2` | another registry: a first segment containing `.` or `:`, or `localhost`, is a host |
| `deepwriter#sha256:9f3c…` | pinned to an image manifest digest |
| `deepwriter@prod` | run on the saved runner `prod` |
| `deepwriter@prod/review-42` | session `review-42` of deepwriter on prod |
| `@prod/review-42` | session `review-42` on prod, whatever its agent |
| `review-42` | for commands that take a session: a session on the default runner |
| `deepwriter@rig.acme.dev` | a hostname runner, discovered through DNS (below) |
| `deepwriter@[me@box.example.com:2222]` | an inline SSH runner |
| `deepwriter@[https://rig.acme.dev]` | an inline HTTPS runner |
| `layer:opencode`, `agent:x`, `session:y` | explicit kind, when the command can't infer it |
| `./review-42.rig` | a local file: an image archive or an overlay |

**Parsing rules**

1. A leading `./`, a leading `/`, or a `.rig` suffix means a file.
2. Split on the first `@` outside brackets. On the left is the image part and on the
   right the runner part.
3. In the image part, a `#` starts a digest and a `:` after the last `/` starts a tag.
   Tags default to `latest`.
4. The runner part is an alias, a hostname (it contains a `.`), or a `[…]` literal: SSH
   when it contains `user@` or has no scheme, otherwise the URL.
5. A `/` after the runner starts the session name.
6. With no runner, rig uses `RIG_RUNNER`, then the project's `rig.toml` `runner`, then
   `local`.

`@` stops being a tag separator. `name@tag` is gone, with no compatibility shim.

### Canonical form

```
rig://<runner-did|handle>/<agents|layers|sessions>/<name>[/tags/<tag>|/digests/sha256:<hex>]
rig+ssh://[user@]host[:port]/…    rig+https://host/…
```

- Sessions: `rig://did:key:z6Mk…/sessions/review-42`.
- Images: `rig://repo.slopkit.dev/agents/deepwriter/tags/latest`, with the registry host
  as the authority.
- The CLI prints this form for `--json` output, stores it in overlays and on cards, and
  accepts it anywhere.
- The existing `rig://acp?…` connect link becomes `rig://connect?…`, so it no longer
  collides with a runner named `acp`.

### Registry layout

Cards move from `agents/<name>@<tag>/` to `agents/<name>/tags/<tag>/` (a moving pointer)
and `agents/<name>/digests/sha256-<hex>/` (immutable). HTTPS card URLs under either path
are valid refs. `catalog.json` lists both. Republish is required.

### Image digest

An image's identity is the sha256 of its OCI image manifest (section 4). The manifest
lists per-path layers whose content is a function of the store paths, so the same Nix
build always yields the same digest, whether rig published it or exported it to a file.
Cards gain `digest` and per-system `digests`. Sessions record the digest they ran on,
plus the root and home store paths.

## 3. Command surface

`rig run`, `rig attach` and `rig logs` are the top-level verbs. Everything else stays
under nouns.

```
rig run <address> [prompt…] [-d] [--new] [--name N] [--json] [--workdir …] [--dev-env …]
rig attach <session-address>
rig logs <session-address> [-f] [--json] [--process]
rig session ls|get|prompt|stop|rm|suspend|resume|export|push|move|shell|exec|cp
rig agent  ls|build|export|import|push|pull|rm|inspect
rig layer  ls|add|rm|…
rig runner add|ls|rm|default|show|dial-stdio
rig workspace new|update
```

`rig runner` replaces `rig runtime login|switch|list`. `rig runtime start|stop|status|gc`
stays as a debug surface for the local runtime.

### `rig run`

1. Resolve the address. It may name a registry image, a local catalog agent (the project
   workspace, then pulled images), a file, or a session.
2. **Existing session with the name on the target runner** (the default name is the
   agent name, as today):
   - live: reattach, or deliver the prompt when one was given;
   - stopped, suspended or archived: resume it, then attach or deliver;
   - `--name N` picks the session name: an existing `N` is reused, a missing one is
     created. `--new` forces a new session, and its automatic name takes the next free
     suffix (`deepwriter-2`). This follows `tmux new -A -s N`.
3. Otherwise make the image available on the runner: pull, build, or push the closure
   (section 6). Then create the session with the workdir from section 6, and attach.

The mode follows the terminal:

| Situation | Behavior |
|---|---|
| A TTY and no prompt | Attach to the harness TTY (section 7). `Ctrl-D` or the harness's detach key detaches; the session keeps running. Until an agent declares `tty`, rig opens a line chat over the same stream as a headless turn. |
| A prompt argument, or stdin is not a TTY | Run one headless turn and stream it. Assistant text goes to stdout; tool calls, progress and errors go to stderr. |
| `--json` | Print the ACP `session/update` objects as NDJSON, then a final `{"result":{…}}` line. |
| `-d` | Create (or resume) the session detached and print its address and web URL. |

Exit codes: `0` when the turn completes, `1` when it fails, `130` on cancel (`Ctrl-C`
sends `session/cancel`), `2` for usage errors.

A first run prints at most three human lines before the agent speaks, all on stderr:

```
pulling deepwriter:latest  182 MB  ━━━━━━━━━━━━ 4.1s
starting deepwriter@local/deepwriter
ready  https://127.0.0.1:7443/sessions/deepwriter
```

Store paths, cache URLs and version-mismatch details move behind `-v`.

### `rig logs`

`rig logs <session>` renders the stored transcript through the same renderer the headless
`rig run` uses. `-f` follows `/logs/ws`. `--process` shows the Process stream instead.
`--json` prints NDJSON frames.

### `rig session prompt <session> <text>`

Delivers one turn and streams it with the same output and exit codes as headless
`rig run`. `rig run <session-address> "text"` is the same operation.

## 4. OCI agent images

### Layout

The archive is an OCI image-layout tar (`oci-layout`, `index.json`, `blobs/sha256/…`).
The same manifests and blobs are what `rig agent push` sends to an OCI registry.

- **One layer per store path.** Each layer is a deterministic tar of
  `nix/store/<hash>-<name>/` (sorted entries, zeroed mtimes and uids, `zstd` with fixed
  parameters). Its descriptor annotations:
  - `org.slopkit.rig.storePath`: `/nix/store/<hash>-<name>`
  - `org.slopkit.rig.narHash`: `sha256-…`
  - `org.slopkit.rig.narSize`: `<bytes>`
  - `org.slopkit.rig.references`: a JSON array of store paths, for `nix-store --register-validity`
- **The config blob** (`application/vnd.slopkit.rig.image.config.v1+json`) holds only
  what identifies the image: `kind`, `name`, `system`, and the root and home store paths.
  The card stays a separate document, so editing a description or an avatar does not
  change the digest. (The first draft put the whole card here; implementation chose a
  stable digest instead.)
- **The manifest** carries `artifactType: application/vnd.slopkit.rig.agent.v1` and the
  annotations `org.opencontainers.image.title`, `org.slopkit.rig.root` and
  `org.slopkit.rig.home`.
- **The index** has one manifest per `system` (`platform.os` and `architecture` are set,
  so `systems` maps onto platforms).

### Deduplication

- **Import** (`rig agent import`, `rig run ./x.rig`, and pulls): for each layer, rig skips
  it when the store path is already valid in the destination store (`$RIG_DATA_DIR/store`
  on a runtime, or the user's store). Otherwise it unpacks the tar to the store path,
  recomputes the NAR hash and compares it with the annotation (a mismatch aborts the
  import), then registers validity with the annotated references. This is the same skip
  `nix copy` performs today.
- **Registries** store one blob per store-path tar. Two agents that share glibc share one
  blob, so `push` and `pull` skip it through standard OCI blob existence checks.

### `--runnable`

`rig agent export --runnable` and `rig agent push --runnable` add a second manifest for
`docker run`, `podman run` and Kubernetes:

- Docker's layer cap (~125) means paths are grouped, using nix2container's popularity
  algorithm and the same deterministic tars. Grouped layers are extra bytes in the file;
  per-path layers that are already alone in a group are shared.
- The config is a normal OCI image config. The entrypoint is the agent's work service
  from `services.json` (its `./` paths resolved against the home, as the runtime does),
  else a login shell; `HOME=/home/agent`, `PATH` from `runtime.json`, and the service's
  env. Two extra layers make the closure a root: `/bin`, `/usr`, … link into the session
  root, and the home is a writable copy with `copies.json` applied.
- The archive also carries Docker's legacy `manifest.json` for the runnable image:
  `podman load` refuses an OCI layout that holds more than one image, and both engines
  read `manifest.json`.
- What a runnable image lacks without the rig runtime: sandbox enforcement, secretspec
  resolution (the user passes `-e`), session records, the transcript store, triggers, and
  suspend and resume. `rig agent inspect` says so.

### Commands

```
rig agent export deepwriter:v2 -o deepwriter.rig [--system x86_64-linux,…] [--runnable]
rig agent import deepwriter.rig            # adds it to the local inventory, prints the address
rig run ./deepwriter.rig                   # import (deduplicated), then run
rig agent push deepwriter ghcr.io/acme/deepwriter:v2 [--runnable]
rig agent pull ghcr.io/acme/deepwriter:v2
```

### Transport roles

- OCI is the primary publish transport: `rig agent push <oci-ref>`.
- `repo.slopkit.dev` keeps serving the S3 Nix binary cache and the HTTPS cards, now also
  with `digest`.
- A named registry in `config.toml` declares `oci = "https://…"`, `cache = "https://…"`,
  or both. Pull prefers OCI when both are present.
- `rig publish` writes both transports for a registry that has both.

### Offline runs

The runtime resolves an image in this order before touching the network:

1. a digest already in the local inventory (rigdb `images.digest`);
2. a tag mapping in rigdb, unless the user asked for `--pull always`;
3. the network.

`--pull missing|always|never` controls this; the default is `missing` for a digest and
`always` for a moving tag when online. rigdb gains `digest`, keeps every digest a tag has
pointed to, and records `session.image_digest`, so a re-pull no longer orphans the image a
session ran on.

## 5. Session overlays

An overlay is the state a session accumulated on top of its base image. It applies to
that exact base, which it references but never contains.

### Format

An OCI manifest with `artifactType: application/vnd.slopkit.rig.overlay.v1` and
`subject`: the base image manifest descriptor (OCI 1.1). A registry that supports the
referrers API links the overlay to its base the way signatures and SBOMs are linked.

| Blob | Content |
|---|---|
| `overlay.json` | session record: name, lifecycle, `guestWorkdir`, sandbox, `pendingTurn`, `contextEnv` inputs, workdir kind and its origin, base `rig://` addresses (all known tags and registries), the exporting runner's DID, the rig version |
| `home.tar.zst` | files under `$HOME` that differ from the base image's home: conversation state (`.claude/projects`, `.claude/history.jsonl`, `.claude.json`, `~/.local/share/opencode`), `context.json`, `acp-session.json`, `uploads/`, XDG state and caches, plus a list of paths deleted relative to the base |
| `transcript.ndjson.zst` | `session_updates` rows (the ACP transcript) |
| `logs.ndjson.zst` | `session_logs` rows (process frames) |
| `secrets.json` | create-time `env` and the harness auth files that hold credentials |
| `workdir.tar.zst` | the full workdir tree, whatever the workdir kind, `.git` included |
| one layer per store path | the agent-installed store paths from the session's `/nix` upper, encoded like image layers and deduplicated on import the same way |

**Encryption.** The whole overlay is encrypted: every blob above is an age-encrypted
stream. Only the manifest is plaintext: its `subject`, its `artifactType`, a size per
blob, and `org.slopkit.rig.recipients` (key fingerprints only).

- Recipients default to the user's SSH public keys, the same keys bound to their runners.
- `--to` adds more: `ssh-ed25519 …`, `age1…`, `github:<user>` or `gitlab:<user>` (their
  published keys are fetched), or `@<runner>` (that runner's identity key, so it can
  import unattended, for example after `session move`).
- Decryption happens on the importing side: on the CLI for a local import, or on the
  runner when it holds a recipient key. Otherwise the CLI decrypts and streams the
  contents over the authenticated channel.

Encrypted store-path layers do not deduplicate in a registry. Import-time deduplication
still works, because each layer's store path is annotated in plaintext inside the
encrypted overlay manifest. That leaks store path names, which are already public for
anything substituted from a cache. A `--private-paths` flag that encrypts the
annotations too is a roadmap item.

### Export

```
rig session export review-42 -o review-42.rig [--to …] [--with-base]
rig session push review-42 ghcr.io/me/review-42:snap1 [--to …]
```

1. **Quiesce.** Wait for the running turn to settle (with progress on stderr), hold new
   turns, take a reflink snapshot (`cp --reflink=auto`) of home, the workdir and the
   `/nix` upper, then release the hold. `--now` skips the wait and records the in-flight
   turn as a `pendingTurn`, which the importing session replays (for a service with
   `work.replay`) or re-prompts.
2. **Diff home** against the base image's home: the materialize output plus `copies.json`
   destinations. Files that are byte-identical to the base are omitted.
3. **Look up the base.** If the base digest is not in any registry the exporting machine
   knows, export warns, offers `--with-base` (which adds the base image's layers to the
   file and makes it self-contained), and in a TTY asks.
4. **Secrets.** Show secret-looking workdir files (`.env*`, `*.pem`, `id_*`,
   `*.key`). They are included, since the whole overlay is encrypted. The list helps the
   user decide on `--exclude`.

### Run and import

`rig run ./review-42.rig[@runner]` and `rig run ghcr.io/me/review-42:snap1@prod`:

1. Decrypt (section above).
2. Resolve the base by digest:
   1. the target runner's store and inventory;
   2. the overlay's recorded registry refs;
   3. configured repositories, looked up by digest;
   4. the exporting runner, if it is reachable;
   5. failing all of those, an error that names the digest and the exact `rig agent push`
      command to run on the machine that has it.
3. Create a **new** session (a fork): the original name if it is free, else the next
   suffix. Apply the home diff, install the store paths into the session's `/nix` upper,
   unpack the workdir as a `persistent` workdir, import the transcript and logs, and
   restore `guestWorkdir`. Claude Code keys transcripts by cwd, so the path must match.
4. Supply secrets: the decrypted create-time `env`, merged under any `env` the importer
   passes, then the importing runner's own secretspec resolution. A missing required
   secret fails clearly, as `session create` does today.
5. Start, and resume the harness conversation through `acp-session.json` and
   `session/load`.

`rig session move review-42 @prod` exports (encrypting to `@prod`), streams the overlay
directly runner to runner when both are reachable or through the CLI when they are not,
runs it on prod, waits until it is `idle`, then stops and archives the source. No file is
left behind.

## 6. Runners

### Identity

On first start a runner generates one ed25519 keypair. It is:

- the runner's **DID** (`did:key:z6Mk…`), used in canonical addresses;
- the **SSH host key** of its built-in SSH server;
- an **age recipient** (`--to @prod`).

The runner publishes the DID, its endpoints (`https`, `ssh`) and its version at
`GET /.well-known/rig` and in a DNS TXT record `_rig.<host>`:
`v=rig1; did=did:key:…; https=…; ssh=…:2222`.

### `rig runner add`

```
rig runner add prod rig.acme.dev           # HTTPS: browser device-code login, like `gh auth login`
rig runner add box 'me@box.example.com'    # SSH: through the host's own sshd
rig runner add box 'ssh://me@box:2222'     # SSH: the runner's built-in SSH server
rig runner default prod                    # or RIG_RUNNER, or rig.toml `runner = "prod"`
rig runner ls                              # name, DID, transports, version, sessions
```

- HTTPS login: rig opens the runner's device-authorization page. The user approves, and
  rig receives a scoped token through the existing token model (no new credential path)
  plus the runner's DID, pinned trust-on-first-use like `known_hosts`. A changed key
  fails loudly.
- Login uploads the user's SSH public keys (from `ssh-agent`, else `~/.ssh/*.pub`, chosen
  in a TTY). The runner binds each key to the token's scopes, so the built-in SSH server
  accepts that key with exactly those scopes.
- `local` is the auto-started local runtime and is always present.
- The book moves from `runtimes.json` to `~/.config/rig/runners.toml`. Tokens go in the
  OS keyring when one is available, else in that file with mode 0600.

**Unknown runners.** `deepwriter@foo`, where `foo` is not saved:

- A hostname (`foo.example.com`): try DNS `_rig` discovery, then `/.well-known/rig`.
- Otherwise, in a TTY: `Runner 'foo' isn't set up. URL (https://… or ssh://user@host):`.
  rig logs in, saves the runner and continues the original command.
- Without a TTY: fail with `rig runner add foo <url>`. Bracket literals and
  `RIG_RUNNER_FOO=<url>` (with `RIG_RUNNER_FOO_TOKEN`) work without saving anything.

### Transports

Every runner API, every WebSocket, `/exec` and the closure push run over one of:

- **HTTPS**, as today.
- **SSH through the host's sshd:** rig runs `ssh user@host rig runner dial-stdio`, which
  bridges stdio to the local runtime's socket (Docker's `ssh://` pattern). Authentication
  is the host's normal SSH auth, and the runtime trusts the Unix socket peer as that
  host's user (administrative scope).
- **SSH to the built-in server** (default port 2222, `russh`). Authentication uses the
  keys bound at `runner add`. Channels:
  - a `rig-api` subsystem, which tunnels the HTTP API;
  - `ssh review-42@runner -p 2222`, which attaches to the session's TTY surface;
  - `ssh review-42+shell@runner`, a bash shell in the session root (`rig shell`
    semantics);
  - `sftp` and `scp`, rooted at the session's workdir, with uploads going to
    `$HOME/uploads` when the path starts with `uploads/`. The sensitive-path rules of
    `session_files` apply.

### Local builds on a remote runner

When the address names an image the runner cannot pull (a local catalog build, a file,
an unpublished digest), rig:

1. builds or imports it locally;
2. asks the runner which store paths it lacks (`POST /v1/store/missing` with the closure);
3. streams only those as per-path tars (`PUT /v1/store/paths/<hash>`), each verified
   against its NAR hash on arrival;
4. registers the image by digest (`POST /v1/images`) and creates the session by digest.

Progress shows megabytes to send, not the closure size. Nothing goes through a registry.
This needs the `upload` scope plus a new `store:write` scope that `runner add` requests
for the user's own runners.

### Workdir for remote runs

`rig run deepwriter@prod` from a project directory gives the session the project at the
**same path** (`guestWorkdir` = cwd), with a two-way Autobahn sync over the exec channel.
That is the machinery `rig acp` already uses, moved into a shared module. The sync starts
with `run` or `attach` and stops when the user detaches, after a final flush. A session
created by a trigger has no sync.

| Flag | Workdir |
|---|---|
| (default, remote) | live sync of cwd at the same path |
| (default, local) | a host bind of cwd at the same path |
| `--workdir clone:<url>[#ref]` | a clone |
| `--workdir persistent:<name>` | a named persistent workdir |
| `--workdir none` | a fresh empty persistent workdir |

These replace the `--workdir-host`, `--workdir-clone`, `--workdir-persistent`,
`--workdir-ref` and `--workdir-depth` flags.

## 7. Terminal surfaces

A layer declares its interactive terminal surface, collected like `services`:

```nix
tty = {
  command = [ "opencode" "attach" "http://127.0.0.1:\${services.opencode.port}" ];
  # optional: env, cwd ("workdir" | "home"), detachKeys
};
```

- Materialize writes it to `runtime.json` `tty`. If two composed layers set it, the later
  compose entry wins and the agent overlay wins last.
- `rig attach` and `rig run` in a TTY run that command under a PTY inside the session root
  (bwrap enter, with the session env from section 8). The runtime stays harness-blind.
- **Claude Code** (`modules/harness/claude.nix`): its own CLI, as today.
- **OpenCode** (`layers/opencode`): the native TUI attached to the session's
  `opencode serve`.
- **Flue** (`layers/flue`): a new `flue-tui`, shipped in the Flue layer. It is a terminal
  chat client that speaks ACP to the session's Flue service: streaming assistant text,
  collapsible tool calls, dimmed thoughts, and a prompt line. `Ctrl-C` cancels the turn
  and `Ctrl-D` detaches.
- **No `tty` declared:** `rig attach` falls back to following the transcript read-only
  and prints the web URL.

## 8. Session environment and workspace dev environments

Every process the runtime starts in a session sees one environment: the harness, session
services, MCP servers, hooks, triggers, `rig shell`, `exec`, the attach TTY and the SSH
shell. It holds every variable and every binary on `PATH`.

### Detection

In the workdir, rig takes the first of these that exists:

1. `devenv.nix` (`devenv print-dev-env`)
2. `flake.nix` `devShells.<system>.default` (`nix print-dev-env`)
3. `shell.nix`, then `default.nix` (`nix-shell` env)

Then, if `.envrc` exists, rig runs it with direnv semantics (`use devenv` and `use flake`
reuse the evaluation above). `rig.toml` `devEnv = "none" | "devenv" | "flake" |
"flake#<attr>" | "shell"` and `--dev-env …` override detection.

### Evaluation

- The runtime evaluates the dev environment outside the session sandbox, in a **separate
  eval sandbox** (its own bwrap):
  - a read-only copy of the workdir's dev-env inputs;
  - no access to other sessions' directories, the runtime's data, the runtime's secrets or
    tokens;
  - egress limited to the runtime's configured substituters plus the hosts named in the
    lockfile's inputs (github, gitlab, and so on). The runner config can widen this.
- The result (the env and its closure) is cached by a hash of `flake.lock`,
  `devenv.lock`, the dev-env Nix files and `.envrc`. The closure lands in the runtime
  store and is exposed read-only inside the session.
- When those inputs change, rig re-evaluates before the next turn, and a running service
  picks the change up on its next restart.
- An evaluation failure shows in the Process stream and in `rig run` stderr. The session
  still starts with the agent environment alone.

### Precedence

The workspace dev environment wins. From lowest to highest:

1. agent root: layer `packages` → `PATH`, layer `env`, resolved secrets, `contextEnv`,
   create-time `env`
2. workspace dev env: its variables, and its `PATH` prepended

The runtime starts the harness, services, MCP servers and hooks by **absolute store
path**, so a project's devshell cannot replace the agent's own binaries. It still
replaces `git`, `node` and `cargo` for everything they run, which is the point. The
runtime-owned values `CI_PROJECT_DIR`, the service ports and `FLUE_LISTEN` are reapplied
last and stay authoritative.

### Hooks

`shellHook`, devenv `enterShell` and `.envrc` are re-run before **every** process start
inside the session sandbox: they run in the session's root and with its network grants,
not in the eval sandbox. A failing hook writes to the Process log and the process starts
anyway with the static environment.

## 9. Security notes

- Overlays are age-encrypted end to end. The base digest and the recipient fingerprints
  are the only plaintext.
- Create-time `env` is still persisted for replay. It moves from plaintext
  `record_json` to a file encrypted with the runner's identity key (roadmap: OS keyring
  or KMS).
- The eval sandbox runs untrusted project Nix code with network access, so it never sees
  secrets or other sessions.
- The built-in SSH server enforces token scopes per key. `ssh <session>@runner` needs
  `acp` on that session. `sftp` needs `context` to read and `upload` to write.
- Pushed store paths are verified against their NAR hash. A path that fails is rejected
  and never becomes valid.

## 10. Out of scope (roadmap)

- Runner pools and groups (`deepwriter@gpu` with placement), and a scheduler.
- Firecracker memory snapshots in overlays (`--with-memory`).
- `--private-paths` (encrypted layer annotations).
- An OCI-backed hub UI.
- Overlay chains (an overlay of an overlay); v1 rebases onto the image base on export.

# Images, registries and session overlays

## Image refs and addresses

An image is `[registry/]name[:tag][#sha256:<hex>]`; `@`
never separates a tag, it names a runner in an address (`name:tag@runner/session`,
parsed by `rig_core::core::address`; images by `rig_core::core::image_ref`). Canonical
addresses are `rig://<runner>/sessions/<name>` and
`rig://<registry>/<agents|layers>/<name>[/tags/<tag>|/digests/sha256-<hex>]`. Design:
[`docs/superpowers/specs/2026-11-29-run-export-overlays-design.md`](../superpowers/specs/2026-11-29-run-export-overlays-design.md).


## S3 image repos

`rig publish s3://bucket[/prefix]/{agents|layers}/name:tag` or
`rig publish repo.slopkit.dev/<name>:latest` (`--path DIR`; otherwise cwd is searched for
agent/layer config) uploads a **Nix binary cache** at `$repo/cache/` plus business
cards and a repo home page. `rig publish --all <repo>` covers the whole catalog,
minus a layer or agent that sets `publish = false`, and minus every agent that
composes such a layer, because an agent root merges its layers' packages and
would build the opted-out one anyway. A layer root carries only that layer's own
packages, so a layer built on an opted-out layer still publishes. The `chromium`
layer opts out: it builds from source for about an hour and needs more disk than
the CI runner has, so it is published by name from a machine that can hold the
build. HTTPS image refs **are** the card URLs
(`https://host/agents/<name>/tags/<tag>`). Cards, `card.json`, and avatars live under
that key (`object_prefix`); a digest-pinned card lives under
`<name>/digests/sha256-<hex>`. `s3://…/agents/name:tag` is the S3 identity; its public
website URL is the same `/tags/<tag>` object. `card.json` has
`storePath` when the image is a session root (optional `materializeStorePath`);
it does not list the closure. `sizeBytes` is the compressed unique NAR download
(`FileSize`) of a fresh pull: for agents, unique(root∪home). `homeSizeBytes` is
the unique FileSize of home NARs not already in the session root. Agent layer refs
are incremental (shared NARs belong to the first composed layer). `systems[system]`
repeats store paths and those sizes. Pull subtracts paths already in the dest store. Package-less
layers omit `storePath`.


## Image digests

An image's identity is its OCI manifest digest for one system
(`rig_core::oci`): one deterministic tar+zstd layer per store path (sorted entries, uid/gid
0, mtime 1, fixed zstd level), annotated with the store path, NAR hash, NAR size and
references; a minimal config blob (`kind`, `name`, `system`, root and home paths — not the
card, so a description edit keeps the digest). `rig publish` computes it from
`nix path-info --recursive`, caching one blob per store path under
`$XDG_CACHE_HOME/rig/oci/`, and stamps `digest` on the card and on
`systems[s].digest`. The card is written under `/tags/<tag>` and again under
`/digests/sha256-<hex>` for each digest, which is where a pinned pull (`name#sha256:…`)
reads it; a pin naming another system's digest is refused with the host's. A published card
without `digest` counts as changed and is republished. rigdb's `image_digests` table keeps
every digest a tag has pointed to, with the card it came with, so a pin still finds its
store paths after the tag moved; a session record carries `imageDigest`.

## Image files

`rig agent export <ref> -o x.rig [--system a,b] [--runnable]` writes an OCI
image-layout tar (`rig_core::oci::archive`): `index.json` names the per-system rig index
(tagged) and the card as an artifact manifest whose `subject` is that index, so the card
never enters a digest. Small JSON blobs come before layers, so `rig agent import` and
`rig run ./x.rig` stream: a layer whose path `$RIG_DATA_DIR/store` already has is read past,
any other is decoded straight into a NAR (`oci::nar`, no unpacking), checked against its
`narHash` annotation, and `nix copy`'d from a `file://` staging cache with
`require-sigs false`, the same step a pull takes. Import records the card in rigdb, so the
local runtime runs the image offline by digest; `rig run ./x.rig@runner` sends the file to a
remote runner's `POST /v1/images` instead (see closure push in [terminal runs](./terminal-runs.md)). The layer encoder writes names and link targets as bytes — the tar crate's `Path`
helpers normalize `.././a`, which breaks the NAR — and the per-path cache key carries an
encoding version (`LAYER_ENCODING`) to bump whenever the bytes change. `--runnable` adds a
`docker load`/`podman load` image (`oci::runnable`): the 97 most depended-on paths keep their
rig layer, the rest share one, plus a root-links layer and a writable home with
`copies.json` applied; the entrypoint is the `services.json` work service. Docker's legacy
`manifest.json` rides along because podman refuses a layout with several images. It runs
without the runtime's sandbox, secrets, sessions and triggers.

## OCI registries

`rig agent push <ref> oci://host/repo:tag [--runnable]` writes one index at
the tag (`rig_core::oci::registry`): container images first, so `docker pull` takes one, then the
rig manifests marked by `artifactType`, which is how `rig pull oci://…` and the runtime pick
theirs; the card is a blob the index names in `org.slopkit.rig.card`, plus an artifact manifest
whose `subject` is the index. The `oci://` scheme is what routes a ref to a registry instead of a
card repository; the inventory key is `oci://host/repo:tag` (a digest-only pull keeps its
`#sha256:…`, never `:latest`). A registry scopes blobs per repository, so push records which
repository holds each blob in `$XDG_CACHE_HOME/rig/oci/registries/<host>.json` and opens the
upload with `?mount=<digest>&from=<repo>`: a declined mount is an ordinary upload session, never
an extra round trip. Pull fetches only the layers whose store paths the store lacks, decodes them
in parallel, and installs through the same staging cache as an archive import. `localhost`,
loopback and `RIG_INSECURE_REGISTRIES` hosts speak plain HTTP; credentials come from
`RIG_REGISTRY_USERNAME`/`RIG_REGISTRY_PASSWORD`, then docker/podman `auths`.

## Session overlays

`rig session export <s> -o x.rig` / `rig session push <s> oci://…`. The
runtime cuts the overlay (`POST /v1/sessions/{id}/export`, administrative token only: it carries
the create-time `env`, minus runtime secrets and anything shaped like this runtime's token, valid or not, `session_overlay::exported_env` with `TokenStore::looks_issued_here`) as queued work in the session's turn FIFO (`enqueue_session_work`), so the
snapshot lands between turns, and `--now` skips the queue. The hold covers only a reflink snapshot
of the home, the workdir and the `/nix` upper (`session_overlay.rs`); parts are built from the copy
afterwards. Parts: `overlay.json` (record, deleted home paths, the upper's store paths with their
info from the session's store DB), `secrets.json`, `home.tar.zst` (only what differs from the base
home: materialize output plus `copies.json` sources, recorded on `SessionFs.materializePath`),
`transcript.ndjson.zst`, `logs.ndjson.zst`, `workdir.tar.zst` (a git checkout carries `.git` and
what git does not ignore; anything else whole), and one `store/<base>.tar.zst` image-style layer
per added store path. The runtime never holds the user's keys: it streams the plain parts, and the
CLI age-encrypts each as it arrives (`rig_core::oci::overlay::seal`). Only the manifest is
plaintext — part names and sizes, `org.slopkit.rig.base` (the base digest), recipient
fingerprints, store-path annotations — never the session name or agent. Recipients are the
user's `~/.ssh/*.pub` plus `--to`; identities are `RIG_AGE_IDENTITY` files, then
`~/.ssh/id_ed25519` and `id_rsa` (a passphrase prompt only for the matching key).

## Forks

`rig run ./x.rig` (or `oci://…` naming an overlay) decrypts on the CLI and streams the
plain parts to `POST /v1/sessions/import` (administrative): `fork_overlay` installs the store parts
into the shared store, unpacks the workdir as `persistent:<new id>`, imports transcript and logs,
pins the agent to `agent#<base digest>`, and seeds the home (`SessionSpec.homeSeed`, applied by
`session_fs::apply_home_seed` over the materialized home, then the recorded deletions) before
anything starts. A runtime refuses to pull an overlay ref with `OVERLAY_REF_MARKER`; only then does
`rig run` fetch and fork it, so an image run pays no probe. `rig session move <s> @runner` is
export + import + stop through the CLI; a failed copy is deleted and the source keeps running.

## Pull

`--pull missing|always|never` (`rig run`, `rig session create`, the create body's `pull`)
picks the source: inventory first, registry only, or offline. Without it a digest pin
resolves locally first, and a tag asks the registry first and falls back to the inventory
when the registry is unreachable, so a pulled image runs offline.
`nix copy` walks `narinfo` and stores each path once — two agents that share a
layer, or two layers that share glibc, reuse the same cache object. Most nix versions
walk one round trip at a time, so a second nix (`with_warm_narinfos`, a dry-run build)
fills nix's narinfo cache beside it, eight requests at a time. It decides nothing. The runtime
realizes into `$RIG_DATA_DIR/store` (on the relay PVC). Push credentials come from
the **secretspec SDK** (`scopes.s3`). Pull is anonymous. Bare `name:tag` walks
`repositories` in the user-global config (`$XDG_CONFIG_HOME/rig/config.toml`). See
[`docs/rig.config.toml.example`](../rig.config.toml.example) and
[`docs/superpowers/specs/2026-09-02-nix-binary-cache-images-design.md`](../superpowers/specs/2026-09-02-nix-binary-cache-images-design.md).

The local inventory is SQLite at `$XDG_DATA_HOME/rig/rigdb.sqlite`
(`~/.local/share/rig/rigdb.sqlite`); pulled agents and layers and other local state share it.
A pulled agent needs no workspace flake: the flake is only for authoring images.

## Store integrity and GC

- **Image provenance and store integrity** (`registry/local_images.rs`, `registry/store_trust.rs`): every `images` row has a `source`: `pull` (a registry: HTTPS key `https://<host>/agents/<name>/tags/<tag>`, repository `<host>/<name>`; an OCI pull's repository is its `host/path`), `import` (a local `rig agent import`, key `name:tag`) or `upload:<tenant>` (`POST /v1/images`, key `upload/<tenant>/<name>:<tag>`, card digest pinned to the verified one). Name and tag lookups (`find_local_agent`, offline fallback, the webhook fast path) read only `pull` and `import` rows, and a ref with a `/` matches only the `pull` row for exactly that registry key, so an upload never answers a registry ref. `store:write` is minted only for the administrative token in practice. Store copies run with `require-sigs false`, so `StoreTarget::reuse` is the integrity gate: a path already present (chroot store or a session overlay) is reused only when its `ValidPaths.hash` equals the incoming narHash, otherwise the install fails; HTTPS pulls check the closure's hashes (`closure_nar_hashes`) before `copy_from_cache`. `nix/var/rig/path-sources.sqlite` records each installed path as trusted (an HTTPS pull from a host in `RIG_TRUSTED_REGISTRIES`, default `repo.slopkit.dev`) or untrusted (uploads, imports, OCI pulls, other registries). A trusted pull that meets a present untrusted path with another hash evicts it and its referrers (`delete_with_referrers`: `--query --referrers-closure`, then `--delete --ignore-liveness`) and fetches the real one; an untrusted install never evicts a path or downgrades one it reuses, while a path any install copies in was absent and loses its older record before the copy (`claim_untrusted`; a trusted pull vouches for it again afterwards), and every other conflict fails closed. The pull checks every present path of the closure, not only the roots. A session's repository (`LayerOrigin::of_root`, which `RIG_AGENT_RUNTIME_SECRETS` and scoped network rules match) comes from the `pull` row naming its materialized home or, once the tag has moved on, from the `image_digests` card that named it, and then only from the repository whose trusted pull `path-sources.sqlite` records for the path. So a session of a replaced version from a registry outside `RIG_TRUSTED_REGISTRIES` loses its grants. Each store GC pass drops the records of paths the store no longer holds, so a trusted record never vouches for what is installed there next.
- **Names from outside** (`rig_nix::store_path`): whoever publishes or uploads an image chooses the store paths in its card, image config and layer annotations, and the card's `cacheUrl`. Each is checked where it enters (`ArtifactCard::check`, `ImageConfig::check`, `layer_store_path_info`): a path is exactly `/nix/store/<hash>-<name>`, or empty for a layer without packages, and the cache is a plain `http(s)` address. The wrappers that hand these paths to nix check them again. `realized_store_path` always stays inside the store directory, so removing an image deletes nothing else.
- **Who may pull from where** (`backends::Fetch`, `backends/nix.rs` `untrusted_pull_refusal`): a root runtime fetches cards and closures as itself on the pod network, so only the operator's sessions (the `operator` tenant) pull from any registry. Every other session's ref must resolve to `https://` hosts in `RIG_TRUSTED_REGISTRIES` only, and an OCI ref is refused; an image already in the store still runs. The other fetches of client-supplied data are covered elsewhere: workspaces and flake builds are admin-only, HTTP work goes through the session's relay, SSH `direct-tcpip` reaches only the session's loopback, and trigger handlers run sandboxed.
- **Store GC** (`gc.rs` `closure_basenames`): the closure of the referenced roots (each session's root and materialized home, the `nix` it mounts and the runtime's own, every `images` and `units` row) is read from the Nix databases themselves: the shared store's and each `sessions/<id>/nix/state/db`, since a fork's root lives in its overlay and needs paths of the shared lower store. A root that no store holds (an index entry for a path never realized here, such as a layer card's root) is skipped and logged. A root in the shared store that no database registers, or a shared database that cannot be read, still makes the pass keep every path.
- **How often** (`gc_tick`): the reaper runs a GC pass every `RIG_LIFECYCLE_TICK_MS` (one minute), but its store part, which copies every session's Nix database under the store lock, at most every 30 minutes (`STORE_GC_INTERVAL`) and on the first pass after start. A store part skipped because the lock was busy is tried again on the next tick. The other parts (orphan and expired sessions, recycled overlays, tombstones, the artifact cache) run on every tick. `POST /v1/gc` (`gc_pass`) always does the store too.
- **One store lock** (`gc::store_lock`, a tokio `RwLock`): pulls and resolves (`resolve_agent_materialize`/`resolve_agent_root`) and an image import or push (`store_push::import`, after spooling) hold it for reading around the install. A create holds it only while it installs and records the image's outputs, not through the clone or the runtime start: it then holds its roots (`gc::hold_roots`) until `run_create_locked` writes the record that names them (`gc::HeldRoots` releases them on every return), and a pass keeps every held root (`gc::in_flight_roots`) however old. GC takes the write lock with `try_write` for up to 30 s (`STORE_LOCK_WAIT`) and skips its store pass when it cannot, because a queued writer would block every new create. Take it once per entry point, never nested: a reader waiting behind a queued writer deadlocks.
- **Age** is the path's `registrationTime` from the shared database (Nix sets every store mtime to 1), an unregistered entry's ctime; a registered path younger than `grace` is a root with its closure. Dot entries (`.links`) and `*.lock` are never touched.
- **Deletion** (`local_images::delete_store_paths`, also behind `rig agent remove`) drops the `ValidPaths`, `Refs` and `DerivationOutputs` rows in one transaction, keeps any path a survivor still references, then removes the directories.
- **Session databases** are never opened in place: `copy_session_file` opens `sessions/<id>/nix/state/db/db.sqlite` (and `-wal`) beneath the session dir without following links, `O_NONBLOCK`, and copies it only if it is a regular file with one link under 256 MiB into `$RIG_DATA_DIR/.gc-scratch` (0700, removed after the pass), which is checkpointed and probed before use. A session whose copy fails does not stop the pass: GC keeps every shared path registered by that session's last run (`session_pin_secs`: created, last active or stopped; now while it runs), plus its closure, and logs it.
- **Image refs** (`parse_image_ref`, `OciRef::parse`): every segment must be plain: no `.`, `..`, empty segment, `%` or leading or trailing dot on the host, so the recorded key is exactly the URL fetched.
- **The pass reads each database once, whole** (`StoreGraph`), since creates wait for it. What a path references is the union over all databases; one that fails while it is read makes the pass keep every path. So does a session list or a `sessions/` directory that cannot be read. The session roots are read again under the store lock (`live_store_roots`), so a session created while the pass waited for it keeps its paths. A session database whose `ValidPaths` or `Refs` is not a real table, or that names a path over 4096 bytes, is refused before that, like one whose copy fails.
- **Client workspaces on root:** `create_session` refuses `workspace` from a token that is not administrative (403), and `catalog_build_refusal` refuses a workspace under the data dir, because a catalog build evaluates the workspace's flake as the runtime.
- **Forks** (`session_overlay::unpack_fork`) install their store paths into the fork's own overlay (`seed_session_store`, `StoreInstaller::into_overlay`), never the shared store, and every entry into a session (exec, shell, SSH, trigger handler) mounts that overlay (`nix_store`).

## Registry addressing

- Artifacts may carry **any tags**.
- Prefer **`name:latest`** as the default moving tag; content digests (`name#sha256:…`) remain the source of truth for pulls when pinned.
- A requested tag is **authoritative**. `rig publish …:v1` publishes and probes `:v1` only — it never mirrors to `:latest`. Move the moving tag with `--tag latest`.
- `--tag` repeats, for named images and for `--all`. Named images get **every** requested tag: a tag that already carries this image stays, the others are written. With `--all` the **first** tag decides whether an image changed, so a commit tag is written only for the images that commit changed.

## Publish skips work it has already done

- One `rig publish` evaluates the workspace once and builds every package together, however many
  images and tags it was given. A layer that several agents compose is published once, before
  them. Images are then published several at a time, and one that fails does not stop the others:
  the command names each failure and exits 1. Prefer one call with many refs to many calls, since
  each call pays for the evaluation again.
- `rig publish` reuses `$XDG_CACHE_HOME/rig/nix-cache` and skips `nix copy` when the closure
  is already there. It skips the cache upload and the new card when the remote `card.json`
  for the tag being published already carries this image. An agent is the same when its root
  and home store paths are: the home holds the text and settings of every composed layer. A
  layer is the same when its `storePath` is (package-less: none) **and** `flake.narHash` is the
  hash of the source this publish would ship, because skills, `AGENTS.md` lines, models and
  egress rules are in no package. That hash is `nix hash path` of the layer directory: the
  same source gives the same hash on every machine and system.
- An unchanged image still gets its page re-rendered from its stored card, so a page follows
  the current renderer: the tag being published and the tag the home page links to, once per
  run. For the linked tag only the HTML page is written, never its `card.json`. Pages of older
  tags, and of images this workspace does not publish, stay as they were written.
- The cache sync covers only the closure of the paths this publish copied, never the whole
  local cache: that directory keeps every image built on the machine, and walking it re-PUT
  thousands of unrelated narinfos per publish.
- A narinfo or `nix-cache-info` is PUT only when the remote object is missing or its size
  differs, so an unchanged republish uploads nothing and a stale narinfo is still replaced,
  unless a card already names its closure (below).
- One run memoizes the keys it ensured, so a layer published before the agents that compose
  it is not probed again.
- A card is written after its closure is uploaded, so the store path in a card is the checksum
  both sides share. The closures named by the cards publish reads anyway (the tags it is asked
  for) are never probed; only what a new image adds to them is. An object someone deleted from
  `cache/` by hand is therefore not repaired while a card still names it: remove the image with
  `rig repo remove` and publish it again.
- Publish writes exactly the requested tags: no implicit `:latest`, no added SHA tags.

## `repo.slopkit.dev`

The default named registry is `repo.slopkit.dev`, a Garage website bucket.
Several projects publish to it, often at the same time, so no publisher edits `catalog.json`.
Each image owns one object, `catalog/{agents|layers}/<name>.json`, and `catalog.json` and the
home page are built from all of them (`rig-cli/src/registry/catalog_store.rs`). Garage has no
conditional writes to lock with, so a publisher lists the entries again after it wrote the
catalog and starts over when one changed: whoever writes last has seen every entry. Two
publishers of the *same* image still race for its tags, and the last one wins. The bucket, its ingress and CORS
headers are the Push static app `deploy/repo/deploy.nix` (jobs `deploy:repo` / `wait:repo`,
`staticUpload = false`: Push uploads nothing). `rig publish` in CI uses the Push-created key
from Secret `slopkit-rig-repo/slopkit-rig-repo-s3`, copied into the masked `AWS_*` CI
variables.

# End-to-end tests

`tests/e2e/run.sh` exercises the whole `rig` tool — installer, CLI,
background runtime, registry pull, session create (nix backend + bubblewrap),
session shell, and the hosted web pages — inside a throwaway privileged
container. Nothing is written to the developer machine's home, nix store, or
`$XDG_DATA_HOME`.

These tests are deliberately **not** wired into CI: they need network access,
a privileged container (bubblewrap user namespaces), and several minutes to
bootstrap nix-portable and realize a session root.

## Run

```sh
tests/e2e/run.sh
```

By default it installs the published `rig` from
`https://rig.slopkit.dev/install.sh` and pulls
`repo.slopkit.dev/deepwriter:latest`. Use `repo.slopkit.dev/support:latest` for a
smaller pull.

## Knobs

| Variable | Default | Meaning |
|---|---|---|
| `RIG_E2E_CONTAINER` | auto (`docker`, then `podman`) | Container runtime |
| `RIG_E2E_IMAGE` | `debian:bookworm-slim` | Base image |
| `RIG_E2E_AGENT` | `repo.slopkit.dev/deepwriter:latest` | Agent image to pull/create |
| `RIG_E2E_SESSION` | `e2e-<epoch>` | Session name |
| `RIG_E2E_PORT` | `18080` | Runtime port inside the container |
| `RIG_VERSION` | `latest` | Published CLI version to install |
| `RIG_E2E_INSTALL_URL` | `https://rig.slopkit.dev/install.sh` | Installer URL |
| `RIG_E2E_SOURCE` | `install` | `install` (published) or `bin` (local build) |
| `RIG_E2E_RIG_BIN` | — | CLI binary for `RIG_E2E_SOURCE=bin` (static/musl) |
| `RIG_E2E_RUNTIME_BIN` | — | Runtime binary for `RIG_E2E_SOURCE=bin` |

Testing a local build (build the static binaries first):

```sh
RIG_E2E_SOURCE=bin \
  RIG_E2E_RIG_BIN=dist/rig-linux-x64 \
  RIG_E2E_RUNTIME_BIN=dist/rig-runtime-linux-x64 \
  tests/e2e/run.sh
```

## What it asserts

- installer puts `rig` + `nix` on `PATH`
- `rig version` prints
- `rig workspace new` scaffolds a `flake.nix`
- `rig pull` / `inspect` / `agent list --pulled` work against the registry
- `rig session create --backend nix` starts, `session list`/`get` see it
- `rig shell --script` runs inside the session (`/home/agent/workdir`)
- `/healthz` and the summary page respond
- the session detail page loads via the one-time login ticket, and replaying
  the ticket returns `401`
- `rig runtime stop` shuts the background runtime down

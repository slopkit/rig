# Hunt end-to-end tests of the runtime UI

`e2e/` is a [Hunt](https://gitlab.techtailors.net/slopkit/hunt) suite for the runtime's web UI. It does what a person does: opens the Sessions page, opens Settings and enters the runtime token, starts a Session of the `echo` agent, writes a message in the chat and checks that the agent replied. The runtime is an Observed Environment: Hunt reaches it only through a browser.

| Piece | Where |
|---|---|
| Feature and Scenario (`@smoke`) | `e2e/features/runtime.feature` |
| Steps (`@slopkit/hunt`, `ctx.browser`, `ctx.screen`) | `e2e/steps/runtime.ts` |
| Hunt configuration | `e2e/hunt.toml` |
| Local run: start a runtime, run, stop it | `scripts/test-e2e.sh` |

Screens the Scenarios reach: `sessions` (states `token needed`, `signed in`), `settings` (state `token invalid`), and `session` (states `ready`, `replied`). Each is a screenshot Snapshot.

## Run it

Against a local runtime, started and stopped for you (needs `devenv shell`, and `agent-browser` with a Chrome on `PATH`):

```console
$ devenv shell
$ scripts/test-e2e.sh
```

The script builds `rig` and `rig-runtime` from the checkout (or uses `RIG_BIN` and `RIG_RUNTIME_BIN`), exports the `echo` agent (`rig agent export echo`) and imports it into the runtime's own data directory (`.rig-e2e/data`, so your runtime is never touched; `rig agent import`), starts the runtime on a free port with a fresh random token, and runs `hunt run`. The import is what puts `echo` in the Sessions page's agent list: the page starts agents the runtime has pulled or a catalog lists, never a workspace agent by bare name. Arguments go to `hunt run` (`scripts/test-e2e.sh -t @smoke`).

Against a runtime that is already running (a deployed or preview one), name it and give its token; nothing is started:

```console
$ RIG_RUNTIME_URL=https://rig-runtime.example.dev RIG_RUNTIME_TOKEN=… scripts/test-e2e.sh
```

or call Hunt directly from `e2e/` (`npm ci` once, with `hunt` and `agent-browser` on `PATH`):

```console
$ cd e2e && RIG_RUNTIME_URL=… RIG_RUNTIME_TOKEN=… hunt run
```

Against a merge request's preview (the `review/<branch>` environment `deploy_review` creates). The preview's token is in that job's artifacts, readable by the project's developers:

```console
$ glab job artifact refs/merge-requests/<iid>/head deploy_review   # writes ./preview-runtime-token
$ cd e2e && RIG_RUNTIME_URL=<preview URL> RIG_RUNTIME_TOKEN="$(cat ../preview-runtime-token)" hunt run
```

The preview URL is the MR's environment link, or `PUSH_ENVIRONMENT_URL` in the job's `push-environment.env`. When `@slopkit/hunt` cannot be installed from the registry, link the copy Hunt's layer (`rig/layers/hunt` in slopkit/hunt) ships instead of `npm ci`: `mkdir -p node_modules/@slopkit && ln -s "$HUNT_SDK" node_modules/@slopkit/hunt`.

The runtime needs the `echo` agent, started by name: pulled (`rig agent import`) or in a catalog the runtime lists. The Scenario starts it and stops it again when it ends, so it leaves no running Session behind. The URL and token are read from the environment only; the token is the runtime's administrative token, the one Settings asks for.

`hunt` comes from `$HUNT_BIN`, `PATH`, or the released binary, which the script downloads once into `.rig-e2e/`. `@slopkit/hunt` comes from the slopkit/hunt npm registry (`e2e/.npmrc`).

## Baseline

A Screen's screenshot is compared with the Baseline in `e2e/features/__snapshots__/`. None is committed: the first run writes it (`hunt run`, or `-u` to replace it), and the Baseline belongs to the Reference Environment, so it is committed after a run there. On any other machine without the Baseline's images a differing screenshot is "unverified", which fails its Step from hunt 0.5.0 (the `hunt` layer's version) and passes in older ones. `[server]` in `e2e/hunt.toml` points at the hosted Hunt service (`https://hunt-server.slopkit.dev`, project `rig`): with `HUNT_TOKEN` set, `hunt run` fetches the Baseline images it lacks, sends a video of each Scenario (it needs `ffmpeg`, which the `hunt` layer ships), and `hunt upload` publishes the run there. The agency tester gets that token from the runtime (`deploy.nix`). The Sessions list, its counters, the version and the Session's name and status are masked, and `tolerance_percent = 1.0` in `e2e/hunt.toml` covers the uptimes inside the chat's shadow DOM.

## Things to know

- **`--disable-web-security`.** Hunt puts `traceparent` and `baggage` on every request the page makes. The pages load the UI kit from `ui.slopkit.dev`, whose CORS preflight does not allow those headers, so without the flag the kit never loads and Settings does not open. `e2e/hunt.toml` passes it to the browser. It goes when the kit host allows `traceparent, baggage` or Hunt scopes its headers per origin (Hunt's `docs/browser.md`, "Known limit").
- **The chat is in a shadow DOM**, so text selectors do not see its messages. The Steps read the text of every open shadow root with `ctx.browser.eval`.
- **Not in CI.** A review deploy (`deploy_review`) keeps its `RIG_RUNTIME_TOKEN` in a developer-only artifact for a person or the agency tester to download, but nothing says its catalog lists `echo`, so a Hunt job (the `slopkit/hunt` catalog component) may have no agent to start. Until a catalog lists `echo` the suite is run by hand, or by the agency tester on a merge request's preview.

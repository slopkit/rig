# Terminal runs (`rig run`, `rig logs`, `rig session prompt`)

`rig run <address> [prompt…]` is the one command. The address follows the
[image refs and addresses](./images-and-registries.md#image-refs-and-addresses) grammar; `@runner`
picks the runtime (a saved name, `local`, a hostname, `@[https://…]`, `@[me@box]` /
`@[ssh://…]` (see [SSH runners](./auth-and-runners.md#ssh-runners)), or a pinned `did:key`) and conflicts with `--runtime`.

- **Reuse, resume, create.** The target session is the address's `/session`, else `--name`,
  else the image's artifact name (`deepwriter`). A live session (`creating`/`running`/`idle`)
  is reused; `stopped`/`suspended`/`archived` is resumed first; `failed` is refused with a
  pointer to `--new`. `--new` sends no name, so the runtime picks the next free suffix.
  `--workdir` applies to new sessions only and warns otherwise.
- **Modes.** A prompt argument, or piped stdin, runs one headless turn. A terminal without a
  prompt attaches the agent's `tty` when it declares one, else opens a line chat (`Ctrl-C`
  cancels a turn; `Ctrl-C`/`Ctrl-D` at the prompt leaves the session running). `-d` prints the session summary
  and runs no turn.
- **Output.** `rig-cli/src/render/` is the one renderer: assistant text on stdout, the
  replayed user prompt, thoughts and tool calls on stderr (dimmed on a colour terminal), so
  `rig run x "…" > out.md` captures only the reply. `--json` prints each ACP update object
  as a line, then `{"result":{"stopReason","session"}}` or `{"error":{"message","session"}}`.
- **Exit codes.** `0` turn done, `1` failed, `2` usage (bad address, unknown runner,
  conflicting flags — an unknown `name@word` runner suggests `name:word`), `130` cancelled.
- **Turn transport.** `POST /v1/sessions/{id}/prompt` with `{ prompt }` streams the turn as
  NDJSON: `{"update":…}` per update stamped with this turn's id, then one
  `{"result":{stopReason,turnId}}` or `{"error":{message,turnId}}`. It accepts
  `creating`/`running`/`idle`/`archived` sessions (a `creating` one waits for the create to
  settle) and answers `409` otherwise. Closing the response cancels the turn exactly like ACP
  `session/cancel` (`cancel_acp_work` + clearing the active turn). The bulk `POST /acp`
  JSON-RPC route stays; editors keep `/v1/acp`.
- **Local catalog agents.** `POST /v1/sessions` takes `workspace`, the CLI's project root,
  persisted on the record. When set, the `nix` backend builds the agent from that directory
  (it must be absolute and hold `flake.nix`) instead of the runtime's cwd, and treats a bare
  name as a catalog agent even outside a git root. A remote runner cannot build from this
  checkout, so `rig run <workspace-agent>@runner` builds here and pushes the closure (below).
- **Closure push.** `POST /v1/store/missing { paths }` answers which store paths
  `$RIG_DATA_DIR/store` lacks; `POST /v1/images` takes an image file and imports it with
  `oci::import::import_partial_archive`: the archive may omit layers (`ArchiveContents::omit`)
  only for paths the store already holds, every other layer is decoded and checked against its
  NAR hash, and the card goes into the runner's inventory. Both want `store:write` (or the
  administrative token) on a token bound to no session. `rig run` encodes the workspace agent
  (`image_file::prepare`), sends only the missing layers with a byte counter on a terminal, and
  creates the session as `name#sha256:…`; a second run sends no layer. `rig run ./x.rig@runner`
  sends the whole file and the runner reads past what it has. A remote runner resolves a
  workspace agent's secrets from its own environment, so the local required-secret check only
  runs for a local runtime.
- **Workdir sync on a remote run.** A session whose workdir is this directory's
  `persistent:t3-<project>-<hash>` (what `rig run` creates remotely) is kept in step by
  `rig-cli/src/sync/` (`RunSync`): one `autobahn sync --mode two-way-conflict <cwd>
  rig-<id>:<host workdir>` before the first turn, before each chat turn, and when the run ends,
  through the same `acp-rsh` shim the editor proxy uses. It writes no Autobahn configuration;
  `rig acp` keeps its pair in step with `autobahn sync --watch` and writes none either. A
  session that keeps its files elsewhere, or a missing `autobahn`, is one stderr line and the
  run carries on. Autobahn installs its own executable as the remote agent, so a dynamically
  linked (nix-built) Autobahn cannot start inside a session root that lacks its loader: use a
  static build until the root carries one.
- **`rig logs <session> [-f] [--process]`** reads `/logs/ws`: the backlog through the same
  renderer, then live frames with `-f`. `--json` prints the frames.
- **`rig session prompt <session> [text…]`** resumes a resumable session and delivers one
  turn with the same output and exit codes.

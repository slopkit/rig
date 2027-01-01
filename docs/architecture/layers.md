# Layers (capability model)

Layers are the unit of composition. Agents use ordered compose lists. Later layers override earlier ones unless a path is **mergeable**. Every agent composition starts with **base** (`repo.slopkit.dev/base:latest`); agents do not list it.

Layer flakes expose one self-contained `layer` module; agent flakes expose `agent` plus their
packages; the engine owns `lib.eval` / `lib.materializeAgent`, and `rig.lib.workspace` binds
local modules and flake inputs into one catalog
([flake architecture ADR](../adr/2026-08-30-flake-architecture-adr.md)). Compose with
`nix build <agent-flake>#default -o .agent`.

**A layer carries its own source directory.** The `layer` module has a `source`
option. `rig.lib.workspace` injects the directory each assembled layer came from
(`layers/<name>`, a flake input's `outPath`, or `layers/base`) as a default, and
a standalone layer sets `source = ./.`. `lib.eval` exports it as the catalog
entry's `dir`, which `rig publish` archives as that layer's flake. A consumer
composing kit layers therefore passes `layerModules` and never enumerates sibling
layer directories; `layerDirs` stays as a fallback for a module with no `source`.

**Package-less layers** (for example `unslop`) are not bwrap roots and carry no shell; they
still merge into agent roots that are.

## Skills (native entity)

Skills are first-class composed data, not a harness-specific file drop.

- Layers **declare** them (`agent.layers.<name>.skills` — local `path` or GitHub `repo`+`rev`+SRI `hash`).
- `lib.eval` **collects** them onto the agent (`agent.skills`; later compose entries win on the same name).
- Materialize always installs the canonical tree at `skills/<name>/`.
- The `layers/opencode` layer installs that tree into `.config/opencode/skills`, `.agents/skills`, and `opencode.json` `"skills": ["~/skills"]`; Claude Code’s harness module installs it into `.claude/skills`. Defining a skill is enough — do not add per-harness copies or `files."opencode.json"`.

GitHub skills are pinned with **`rev` + SRI `hash`** (`sha256-…`), resolved by Nix via `pkgs.fetchFromGitHub` in [`modules/agent/skill-src.nix`](../../modules/agent/skill-src.nix) during `materialize.nix`. Optional `skill` selects a subdirectory (`skills/<name>` or `<name>`). Example:

```nix
skills = [{
  name = "find-skills";
  repo = "vercel-labs/skills";
  skill = "find-skills";
  rev = "435076e78988e1e6ec40d00b0b1d76bdbbc5419a";
  hash = "sha256-qD+gGPYjgbArf1Nz5rtlJVCS/2KNTuspag/B079l014=";
}];
```

If the repo contents at that rev change, the hash no longer matches and the Nix build fails. Kit does **not** run `npx skills add` or pass skill paths into Nix.

Local and GitHub skills compose the same way in the ordered layer list.

## Models (portable)

Layers declare `models.default` and `models.providers.<id>` (`kind`, `baseURL`, `apiKeyEnv`, model display names). Harness modules map that into vendor config. The DeepSeek layer is a model provider, not an OpenCode JSON file. `kind` is `openai-compatible` or `anthropic`; an `anthropic` provider (`layers/anthropic`) uses the harness's built-in Messages API provider.

`models.effort` (`minimal` … `max`) sets the default model's reasoning effort and `models.cacheLifetime` (`5m` or `1h`) how long an `anthropic` provider keeps a cached prompt prefix; a later compose entry wins and unset leaves the harness's default. An agent sets the same options on `agent.models`, applied after its layers. Only OpenCode maps `effort` and `cacheLifetime`; Flue ignores them. A client that picks another model over ACP drops `effort`, and picking the bare agent again does not bring it back: OpenCode reports its first model without the effort. `agents/oracle` sets all of them, because its whole corpus stays in one cached conversation; the `bundled-oracle-agent` check reads the requests it really sends.

## Conversation

Layers and agents set `conversation` ([`conversation.nix`](../../modules/agent/conversation.nix)); a later compose entry's set value wins, then the agent's. `autoCompact` and `generateTitle` (on unless set) turn off the harness's own summarizing and its title call. `systemPrompt` replaces everything the harness puts before the conversation (its own prompt, `AGENTS.md`, `CLAUDE.md`, skill and MCP guidance, date, paths) with one text, or with nothing when it is empty. OpenCode and Claude Code map all three and `disableNativeTools`; Flue ignores them.

`layers/airgap-base` sets all four, for testing what a prompt does by itself. `agents/airgap-opencode` and `agents/airgap-claude` add a harness and nothing else. `bundled-airgap-agents` reads every request they send from a workdir that allows all tools and brings its own instructions, hook and MCP server.

## Harness modules and OpenCode

Each harness is a Nix module in [`modules/harness/`](../../modules/harness/) that receives the composed agent (`skills`, `hooks`, `models`) and returns generated `files` plus `skillLinks` to canonical `skills/`.

| Harness/module | Skill install | Generated from |
|---|---|---|
| **claude, flue** | `.claude/skills` / service files | Claude hooks → `.claude/settings.json`; Flue → session service + `harness.json` (portable hooks) |
| **`layers/opencode`** | `.config/opencode/skills`, `.agents/skills` | models → native 2.x `opencode.json` (`providers`, `permissions`); hooks → `.opencode/plugins/kit-hooks.js`; collected tools → `.opencode/tools/` + `.opencode/plugins/kit-tools.ts`; service → `services.opencode` (ACP on stdio, no `ready`), `tty` → TUI on a fork |
| **`layers/claude-code`** | (the claude module's `.claude/skills`) | no vendor files; `claude` + `claude-agent-acp` packages, `services.claude` (ACP on stdio, no `ready`), `tty` → `claude` |
| **`layers/codex`** | none yet | `codex` + `codex-acp` packages, `services.codex` (ACP on stdio, no `ready`), `tty` → `codex`; `acp.sh` writes `~/.codex/auth.json` from `CODEX_AUTH` or `OPENAI_API_KEY` |

Materialize applies the Claude and Flue harness modules, plus the stacked OpenCode layer when present. OpenCode is not a harness module. `packages.opencode` is an alias of `default`. `rig build --harness opencode|claude` still checks that harness’s files exist; it does not build a different derivation.

Cursor, Windsurf, Pi: add a module when needed (`docs/superpowers/roadmap.md`). Codex has a layer but no harness module yet (below).

**OpenCode 2.x (`layers/opencode`).** `pkgs.opencode` from the flake's nixpkgs. `services.opencode` runs `harness/opencode/acp.sh`: `cd` to the workdir, then `opencode acp`, ACP on stdio with no `ready` probe (2.x dropped `--cwd/--hostname/--port`; `session/new` carries the cwd). `opencode acp` starts a private `opencode serve --stdio` (random port and password) and exits when stdin closes; it advertises `loadSession`. Nothing runs at build time, so there is no init home and no npm install: the generated plugins import nothing from npm and the openai-compatible provider is built in (`@opencode/ai/providers/openai-compatible`). `opencode.json` is native 2.x config: `providers.<id>` with `package`, `env: [apiKeyEnv]`, `settings.baseURL` (kind `anthropic` names no `package`, so OpenCode's bundled catalog supplies package, limits, prices and effort levels, and takes `settings.cache.ttl` from `models.cacheLifetime`); a model's `cost` → `cost` (the base price: OpenCode has one per model, so `peak` is dropped) and its `contextWindow` → `limit.context` (not for kind `anthropic`), because OpenCode reports a turn on a model it has no price for as costing 0; `models.effort` → `agents.build.model` = `<default>#<effort>`, because 2.x drops a `#effort` from the top-level `model` and `build` is its default agent; `conversation.generateTitle = false` → `agents.title.disabled`; `conversation.autoCompact = false` → `compaction.auto = false`, which stops the overflow and background compactions too; `disableNativeTools` → `permissions` = deny `*`, then allow each layer tool; a workdir's own `opencode.json` comes after those rules and can allow every tool again, so `kit-hooks.js` also takes every other tool out of the request and refuses its call; `conversation.systemPrompt` → a `context` hook in `kit-hooks.js` that replaces `system` and drops the instruction updates OpenCode adds later as system messages. Plugins are 2.x modules (`export default { id, setup(ctx) }`) that OpenCode finds in `$HOME/.opencode/plugins/` (configured plugin paths must be directories, so the layer relies on discovery): `kit-hooks.js` registers the portable hooks and `kit-tools.ts` adds each layer tool with `ctx.tool.transform`. A layer tool source (`tools.<name>.source`) default-exports `{ description, input, execute }`: `input` is JSON Schema and `execute(input, context)` returns a string or `{ content }`; the V1 `tool()` helper from `@opencode-ai/plugin` is gone. `.config/opencode/service.json` is `{"disabled": true}`, so no `opencode` command in a session (the TUI, `opencode run` in `rig shell`) starts OpenCode's background service: its startup sweep resumes every turn whose claim is still held, including the turns the ACP service is running. Separate private servers sharing the store do not sweep.

**Claude Code (`layers/claude-code`).** With `disableNativeTools` or a `conversation` setting, `files.nix` writes `harness/claude/claude.sh`, which the adapter (`CLAUDE_CODE_EXECUTABLE`) and the terminal run in place of `claude`: `--disallowedTools '*'` (the client's MCP tools too, and a deny wins over a workdir's settings), `--system-prompt`, `--name` (a named session asks for no title) and `DISABLE_AUTO_COMPACT`. With `systemPrompt` set it also passes `--bare`, or `--safe-mode` when there is no `ANTHROPIC_API_KEY`, because `--bare` reads no subscription token. Claude Code always sends the line "You are a Claude agent, built on Anthropic's Claude Agent SDK."; under `--safe-mode` it also sends a block with the date, model, working directory and platform, which has no switch of its own.

**Codex (`layers/codex`).** `pkgs.codex-acp` (the ACP project's TypeScript adapter, which runs `codex app-server`) and `pkgs.codex` from the flake's nixpkgs; nixpkgs points the adapter's `CODEX_PATH` at that `codex`, so the service and the TUI run one binary. `services.codex` runs `codex-acp` on stdio with no `ready` probe; it advertises `loadSession`, and conversations live in `~/.codex/sessions`, so `~/.codex` is on `lifecycle.keepPaths`. The app-server reads credentials only from `~/.codex/auth.json`: `OPENAI_API_KEY` in env counts only when a client calls ACP `authenticate`, which the runtime does not, and `session/new` then fails with `auth_required`. `harness/codex/acp.sh` therefore writes `CODEX_AUTH` verbatim, or `{"OPENAI_API_KEY": …}`, to that file with mode 0600 before exec. Codex replaces the file (temp file and rename in `~/.codex`) when it refreshes ChatGPT tokens and the old refresh token dies, so the wrapper keeps a hash of the env value it last wrote (`~/.codex/.rig-auth-source`) and rewrites only when the file is missing or the env value changed. `service:codex` is on the secret-guard privileged list, because a fake written into a file is never swapped back. Skills and `AGENTS.md` for Codex wait for a `modules/harness/codex.nix`.

**Writable store trees.** Generators may return `copies` and `initCapture` for any store tree
that must be writable in `$HOME`. Materialize of an agent with `ready.tcp` services creates a
throwaway `$HOME`, runs those services until they listen, snapshots the `initCapture` dests
into a store path and points `copies.json` at them; session create reflink-copies them into
`$HOME` (`cp --reflink=auto`), so a new home installs nothing.

**Harness command files from a pinned tree.** `layers/ponytail` ([agent](../../agents/ponytail-demo/default.nix)) ships upstream's OpenCode commands without copying them into this repo: its generator returns `links` (dest → store path) into the same `fetchFromGitHub` tree its skills pin. A `files` entry would not do: materialize reads each file's content during evaluation, so pointing one into a fetched tree makes the fetch an import-from-derivation. OpenCode 2.5.1 loads `{command,commands}/**/*.md` from each config directory (`~/.opencode`, the workdir's `.opencode`, `~/.config/opencode`) and follows symlinks; a command file overrides the command a skill of the same name adds, which is how `bundled-ponytail-layer` (`tests/opencode/acp-commands.py`) tells them apart over ACP. Claude Code needs no command files: it offers each skill as `/<skill-name>`.

**Store paths named only in config text.** A secret default or an MCP `args` string that names a store path is text, not a Nix reference, and a session root links only `/bin`, `/usr`, `/lib` and `/etc` of its packages, so neither reaches the closure a remote runtime copies by itself. `layers/diagram-design` ([agent](../../agents/diagram-design-demo/default.nix)) carries both through the one package its root links: its `python3` wrapper refers to the Chromium-only Playwright browsers store (`PLAYWRIGHT_BROWSERS_PATH`'s default, also the wrapper's own default) and keeps a `share/` link to the pinned tree its skill, MCP server (`scripts/mcp_server.py`) and command files come from. It ships upstream's export and import commands as `links` into `.claude/commands/` and `.opencode/command/`: their names differ from the skill's, so neither harness would offer them otherwise. `bundled-diagram-design-layer` proves the closure with `closureInfo` on the demo's root and runs `tools/list` on the entry as `mcp.json` names it, then gives that entry to `opencode acp` the way the runtime does and has a stub model call `check` (`tests/opencode/acp-mcp.py`); `diagram-design-layer` runs the skill's `self_check.py` and a PNG export inside the build sandbox, with no network.

**Archify (`layers/archify`)** ([agent](../../agents/archify-demo/default.nix)) pins the `archify` and `archify-pr` directories of `tt-a1i/archify` at one commit; neither has a `skills/` prefix, so `skill-src.nix` takes its second lookup branch. One wrapper package runs the CLI, the PR wrapper and the stdio MCP server on `nodejs_26`, with `--set-default` for four non-required settings: `ARCHIFY_BIN` (the pinned CLI `archify-pr` forwards to, so it does not depend on the sibling layout under `~/skills`), `ARCHIFY_CHROME`, `ARCHIFY_CHROME_NO_SANDBOX=1` and `ARCHIFY_UPDATE_CHECK_DISABLED=1`. As `layers/diagram-design` does, the wrapper refers to the pinned tree (`share/archify`) and to a Chromium-only Playwright browsers store, so both ride in the session root's closure although the secret defaults name them only as text; `ARCHIFY_CHROME` resolves the revision the lock's `playwright-driver` reports and picks `chrome-linux64` on `x86_64-linux` or `chrome-linux-arm64` on `aarch64-linux`. The layer composes `git` and `node` only and adds `procps` for the CLI's `ps`. `bundled-archify-layer` checks the declarations, the closure and `tools/list` on the MCP entry with an empty environment; `archify-layer` runs `doctor`, `pr preflight`, code analysis, `pr build` and `finalize --browser-check` in the build sandbox with no network.

**Flue.** The harness runner stays harness-agnostic: `@flue` and Flue's Node layout belong in
the `flue` layer. Flue runs as a warm session service, with agent Node packages under `/lib`
(Flue-only resolve) and workspace dependencies under the workdir's `node_modules`. Flue's
`/v1/prompt` maps conversation-stream chunks onto ACP `updates` (thought, tool_call,
tool_call_update, assistant text); the runner forwards a generic `updates` array, and ACP
pushes those instead of `{ output }` when the array is non-empty. Only the prompt's own
submission is mapped: Flue's `read()` replays the whole conversation, so
`server/src/submission-chunks.mjs` drops earlier turns' chunks and sends each chunk once (its
`position` is the identity, sent as the update frame's `cursor`; a re-delivery's `after` skips
every chunk up to it, see durable turn replay in [sessions](./sessions.md)). `FLUE_RUN_COST_LIMIT_USD`
(on `services.flue.env`; a positive number, unset means no limit, anything else stops the
service at start) caps what one run (one submission, one runtime turn) may spend:
`server/src/cost.mjs` sums `response.usage.cost.total` of every `turn` event of the submission,
compaction, delegated task and failed calls included, and streams each new total as a
`{"costUsd": …}` frame. At the limit it aborts the run, calls the agent module's optional
`onRunCostLimit({ submissionId, conversationId, spentUsd, limitUsd })` export (at most 15 s;
errors are logged), and answers `ok: false` with `run cost limit reached: $1.02 spent of $1.00`,
which the runtime settles without a replay. A replay's `spentUsd` seeds the total, so a run that
outlives the service process does not start again from $0. Prefer layers that declare
language and runtime dependencies through the generic language modules, so agent and
workspace installs do not conflict.

## Work in a Pile Thread

**`layers/pile`** ([agent](../../agents/pile-demo/default.nix)) is what a session needs that Pile started. Pile sets `PILE_URL`, `PILE_ORG`, `PILE_THREAD`, `PILE_MCP` and `PILE_TOKEN_FILE` at create and uploads a new token to that file before each turn. One program, `pile-session` (`layers/pile/session`), reads the file again for every request, so the token is never in a variable, an argument, a log or the transcript:

- `pile-session credential` is git's credential helper (`~/.config/git/config`). It answers for addresses below `PILE_URL` only.
- `pile-session mcp` is the MCP server `pile`: it passes requests on to `PILE_MCP`. Harnesses list the tools when the session starts, before there is a token. Pile answers `initialize` and `tools/list` without one, so while the token file is missing or empty those two go out without an `Authorization` header. When that fails too (an older Pile answers 401), it answers them by itself, with the list it kept in `~/.cache/pile`, else none, and sends `notifications/tools/list_changed` once the server gave another one.
- `pile-session turns` is a service with `turns` ([sessions](./sessions.md)). It looks at the clones of the organisation's repositories, in the workdir and three directories below it, before a turn's first tool call and after every one, and sends what changed as snapshots (Pile `docs/api.md`). Looking and sending are apart, a look that did not arrive goes into the next one, and calls that ran at the same time are named together instead of guessed. It leaves out what git ignores, large files and files that hold secrets, as Pile's own host does; `src/snapshot.rs` and `src/secrets.rs` are kept like Pile's `pile-snapshot`.

Without the variables all three do nothing. An agent on a runner that enforces egress allows Pile's host itself: a layer cannot know it. `bundled-pile-layer` checks the three commands offline; `scripts/test-pile-layer.sh` runs the layer in a real session with OpenCode, and with `--cost 5000` measures it (5,000 files: a snapshot is stored about 0.1 s after the call ended, the agent does not get slower, the end of a turn waits less than 0.1 s longer).

## Prebuilt binaries and the T3 env

- **`layers/fhs-loader`**: nix-ld at the FHS loader path (`/lib64/ld-linux-x86-64.so.2`, `/lib/ld-linux-aarch64.so.1` on aarch64), so a prebuilt glibc binary (T3's release `t3`, vendored node addons) runs in a session. nix-ld's defaults are patched at build time to the store's glibc loader and a library path of gcc's lib output (libstdc++, libgcc_s, libatomic) and glibc, because the runtime passes no layer env to exec and shell processes; `/etc/profile.d/nix-ld.sh` (read through the layer's `/etc/profile` by login shells) exports the same `NIX_LD` and `NIX_LD_LIBRARY_PATH`. The loader package sets `passthru.sessionRootLinks = [ "/lib64" ]`; `session-root.nix` links an extra top-level dir only when a package asks, so other roots stay the same derivation.
- **`layers/t3-env`** and **`agents/t3-env`**: the home session T3 Code's SSH launcher lands in (no harness). What the runtime does for such a home is the layer's `home` declaration ([personal homes](./auth-and-runners.md)); rig's own code does not know T3. The layer adds procps, a `t3` stand-in (`t3.sh`) that the launcher asks for its version before it looks for a release: it reads the wanted version from the calling script, has the runtime fetch it (`POST /v1/homes/artifacts/t3`), links it at `~/.t3/runtime/versions/<v>` and fails, so the launcher goes on and finds it there (on any fault the launcher downloads by itself; the reason is in `~/.t3/rig-t3.log`; `test-t3.sh` runs T3's own launch script against it, flake check `t3-env-launcher`), `rig` built from this checkout (the same derivation as `packages.<system>.rig`; its default.nix reads `../../nix/rig.nix`, so its published flake archive is not self-contained), and `/etc/profile.d/t3-rig-provider.sh`, which seeds `providerInstances.rig` (`commandPath = "/bin/rig-t3"`, `commandArgs = ["acp"]`) into `${T3CODE_HOME:-~/.t3}/userdata/settings.json` from a login shell, only when the file is missing or empty or a JSON object with no `rig` instance (or the one an earlier version of the layer wrote). A login shell, because the launcher starts T3 with `$SHELL -l -c`, and a script rather than a layer `files` entry, so a re-materialized home never overwrites the user's settings. The agent composes shell, unix-tools, fhs-loader and t3-env and never ages out.
  - **`view/`** shows the owner's other sessions as T3 threads ([design](../superpowers/specs/2026-12-27-t3-session-view-design.md)). `rig-t3-view` (`service.mjs`, the home's `service`) follows the sessions over ACP and drives T3's WebSocket API: it imports each session into the project of its repository, sends the prompt of every turn T3 has not shown into the thread, settles or deletes, and starts T3's server again after a restart of the runtime from the launcher's own records (`server.mjs`). `rig-t3` (`adapter.mjs`) is T3's provider command around `rig acp`: it recognises such a prompt, does not pass it on, and shows the turn that already runs. They share small files in `~/.t3/rig-view/<session id>/` (`state.mjs`); logs and `status` are next to them. Sessions T3 started pass through untouched.
  - **`git`, `glab`, `gh`** (`view/git.sh`, `view/forge.sh`): a repository in `~/sessions` can name programs git runs, so git runs there in a nested bwrap with that session's folder, no network, no home and no token; `push`, `fetch` and `pull` are refused. `glab` and `gh`, which carry the owner's login, run in an empty stand-in repository with the checked branch and remotes.
  - **Tests**: `test-view.mjs` and `test-t3.sh` in the flake check `t3-env-launcher`; `test-git.sh` attacks the wrappers from a repository, in a real home in the VM check `homes`; `e2e/view.mjs` runs the view against a real T3 release and a local runtime. The CI job `t3-nightly` (`scripts/ci/t3-nightly.sh`) runs the last one against T3's newest nightly: on a change to the layer, and daily, where a failure opens one issue labelled `t3-nightly` and a task merge request for agency's developer, and a pass closes the issue.

## Sandbox (default deny)

Each layer may declare **sandbox** policy. **Default for an agent runtime: nothing is allowed** until layers (or the agent) grant it.

| Policy | Default | Layer grants |
|---|---|---|
| **Egress network** | Deny all | Allow by **domain**, **IP**, or **subnet** (CIDR) |
| **Filesystem writes** | Deny all (except runtime-managed ephemeral paths the runtime defines) | Allow writes only under listed **paths** (globs or prefixes) |

Merge across the composition: **union of allow rules** from composed layers — **later layers may widen** (add allows). An agent may set additional allows. Explicit **deny** lists (if present) apply after allows; later compose entries win on conflicting deny/allow for the same selector. Build fails on malformed selectors.

Enforcement is backend-specific (Firecracker net + guest LSM/landlock / runtime proxy; `nix` backend uses the best available host controls and must document gaps). No grant ⇒ no access.

Example (`gitlab` layer):

```nix
sandbox = {
  network.allow = [
    { domain = "gitlab.com"; }
    { domain = "*.gitlab.com"; }
    { cidr = "…"; }  # optional self-hosted
  ];
  fs.writeAllow = [
    "/workspace"
    "/tmp/rig-*"
  ];
};
```

## Files

- **Default:** same destination path from two layers → **build error**, unless byte-identical (then OK, once).
- **Mergeable paths** (configurable; defaults include `AGENTS.md`): concatenate in **compose order** (base → later), with clear separators / provenance headers.
- Non-mergeable conflicts with differing content always fail the build.

## Hooks module (cross-harness)

Layers declare **portable** hooks (`session.start|idle|end`, `prompt.submit`, `tool.before|after`, `permission.ask`, …).
Each harness module or vendor layer maps them into vendor files (Claude `settings.json`, OpenCode plugin, …). Unknown hook ids for a given surface are skipped.

A hook is a shell command. It receives the pending event as JSON and blocks the tool by exiting non-zero:

| Surface | Event | Payload | Blocking |
|---|---|---|---|
| Claude Code | `PreToolUse` (`*` matcher) | event JSON on stdin (`.tool_name`, `.tool_input`) | exit `2` blocks the call and returns stderr to the model |
| OpenCode plugin | `ctx.tool.hook("execute.before")` / `("execute.after")` | `$KIT_HOOK_META` = `{ hook, layer, input, output }`; `input` = `{ tool, sessionID, callID }`, tool input at `.output.args` (shell command at `.output.args.command`); `tool.after` adds `.output.status` and `.output.result` or `.output.error` | `tool.before`: any non-zero exit blocks; the plugin throws the hook's captured stderr |
| Flue service | `agent_start` → `session.start`, `submission_queued` → `prompt.submit`, `idle` → `session.idle`, terminal `tool` → `tool.after` | `$KIT_HOOK_META` = `{ hook, layer, event }` (session events), `{ hook, layer, input }` (`prompt.submit`), or `{ hook, layer, input, output }` (`tool.after`, shell exit code at `.output.exitCode`) | non-blocking; `tool.before` is **unsupported** for Flue (no harness-level pre-tool hook) |

On OpenCode, `prompt.submit` (`ctx.session.hook("prompt")`) and `permission.ask` carry `{ hook, layer, input }` with no `output`; `permission.ask` runs only when a rule evaluates to `ask`, and a non-zero exit turns it into a deny. Session events carry the 2.x `event`: `session.start` on `session.created`, `session.idle` when a turn ends (`session.execution.succeeded|failed|interrupted`), `session.end` on `session.deleted`. OpenCode hooks get stdin from `/dev/null`. The Flue service subscribes to the `@flue/runtime` observation stream before `start()` (`layers/flue/server/src/portable-hooks.mjs`) and reads its `hooks` from `$HOME/harness.json`. Because Flue's shell tool does not flag a non-zero exit as a tool error, `tool.after` reads success from the exit code, not `isError`; `tool.before` cannot block and is skipped, not faked. The JS surfaces share `KIT_HOOK_META`'s 64 KiB bound and drop order through [`modules/harness/hook-meta.mjs`](../../modules/harness/hook-meta.mjs); the Claude surface uses stdin JSON instead. Read stdin only when `KIT_HOOK_META` is unset (`layers/worktrunk/files/worktrunk-git-guard.sh`). `KIT_HOOK_META` is capped at 64 KiB because a single exec env string cannot exceed `MAX_ARG_STRLEN` and a tool argument can: past the cap the encoder drops `output` (`outputOmitted: true`), then everything but `hook` and `layer` (`metaOmitted: true`). Treat a missing field as "no detail available" and fail open, never block on it.

## Capabilities

`depends`, `home` (what the agent's sessions get as [personal homes](./auth-and-runners.md), on a runner that maps the agent), `skills`, `models`, `packages` (Nix pkgs → session root and materialize `.agent/packages` + `runtime.json` `path` for `rig attach`), `mcp`, `services` (collected like `mcp`; materialize writes `services.json`; service `work.kind` is `http` or `acp`, and an HTTP service sets `work.replay = true` to accept a replay of an interrupted turn, and `turns` has the runtime tell the service about turns, see [sessions](./sessions.md)), `secrets` (secretspec), `env`, `contextEnv` (env name → dotted `context.json` path; materialize writes it to `runtime.json`; the runtime applies it to the harness and service env — see [sessions](./sessions.md)), `tty` (the harness terminal `rig attach` runs — see [harness surfaces](./sessions.md#harness-surfaces-tty-and-web)), `files`, `sandbox`, `scripts`, `hooks`, `triggers`, `triggerProvider`, `tools` (harness tools; OpenCode installs `.opencode/tools/<name>.ts` and registers it from `.opencode/plugins/kit-tools.ts` — the attr key is the tool name, e.g. `slack-send-message`; the source default-exports `{ description, input, execute }`; not MCP), `disableNativeTools` (deny built-in harness tools; keep collected layer tools), `chatModules` (how this layer's tool calls look on the session page, below), plus a `module` escape hatch (not auto-imported). First-class `packages` / `scripts` are unioned in `modules/agent/default.nix`. Optional sibling `layers/*/devenv.nix` files may set devenv options (`languages.*`, etc.) behind `config = lib.mkIf config.agent.layers.<name>.enable { … }` for anyone who imports those modules into a devenv — the **root** project devenv does not. Never `imports = config.…`. The `shell` layer contributes `bashInteractive` on `packages`. Agents that need Python list it themselves.

## Cards for a layer's tools

A layer that brings tools can bring how their calls look on the session page: `chatModules = [ ./cards.tsx ]`. Each module imports `registerTool` and the parts of a card from `@slopkit/chat/cards` and registers its cards by tool name (`<server>_<tool>` for an MCP tool). Materialize compiles it with esbuild into `chat-modules/<nn>-<layer>.js`, in compose order, and the page (`web/chat_modules.rs`) puts them before its chat script. rig knows no tool by name, and a call without a card is a plain row.

A module runs with the login of whoever looks at the session, outside the sandbox, so the page takes modules only from an image that a pull from a registry in `RIG_TRUSTED_REGISTRIES` installed (`session_origin::is_from_trusted_registry`), and reads them from the store, never from the session's home. In a session of an uploaded, imported, OCI or locally built image the calls stay plain rows.

## Remote layers (v1 — core)

Fetching layers from a **named registry** is required from day one (not deferred). Registry entries are **flake refs + locks** (`flake-ref.json` with `url` and `narHash` / rev). `rig pull` caches the ref; it does not feed directory copies into materialize. Local paths and remote flakes compose identically as flake inputs. Hub UI may come later; **registry client + flake lock cache** are in v1.

## Layers of a product

A layer that belongs to one product lives in that product's repository, in `rig/layers/<layer>`, with the agents only it needs in `rig/agents/` and a `rig/flake.nix` that calls `rig.lib.workspace`. So it is built from the product's own source and changes with it. This repository keeps the layers that any agent may want, and does not name the products' ones; `pile` is still here, because its repository cannot be read without a login. A project takes such a layer as the flake input `git+<repository>?dir=rig/layers/<layer>`.

A layer that needs files outside its directory sets `source` to the repository's root, and the root `flake.nix` has the layer as its `layer` output: `rig publish` archives `source`, and the archive has to stand alone. A layer names the layers it composes (`layers.git`) and does not say where they come from; the workspace that takes it has to have them.

`scripts/test-outside-layer.sh` (CI job `outside-layer`) loads a layer from outside in each of these ways, with the made-up product in `tests/outside-layer`. When it fails, the change breaks layers in repositories this one cannot see.

## Secrets

- SecretSpec per layer (`extends` + scopes); inject at process start; do not bake tokens into rootfs/snapshots without encryption + policy.
- **A layer names its secrets; the runtime names none.** On session start and on each turn, the runtime reads the materialized manifest chain (`<root>/secretspec.toml` and the `secrets/<layer>.secretspec.toml` files it extends) and resolves every name declared there, required or optional, through the `env` and dotenv providers. That resolved set becomes the harness env, the session services env, and the `GITLAB_TOKEN` used by a `clone` workdir. A host variable no composed layer declares never reaches the session, and a layer's secretspec `default` supplies a value the host lacks. Optional secrets the host does not provide are skipped; `rig session create` and `rig run` still refuse to start a workspace agent when a required one is missing.
- The runtime carries no allowlist of agent secret names and no `KIT_TOKEN_<ROLE>` fallback. Per-role tokens arrive as create-time session `env` (trigger ingress seeds them from `x-kit-session-env`) or in the creating JWT's secret bag (a trigger request carrying a JWT as `Authorization: Bearer` creates its session as that JWT, bag included; the provider secret still admits the request).
- **One precedence, every surface** (`rig_runtime_core::session_secrets`): layer secrets < the creating token's bag < create-time `env`, then context env and fixed values. A session created with a JWT keeps its bag sealed to the runner key (`bagSealed`, apart from `envSealed`, so an export never carries it) and resumes without its caller; a request that carries that JWT on a route naming the session (or on `/v1/acp`, at most every 30 s) re-resolves the bag and reseals the copy, logging removed names. Bag values never appear in responses, logs or overlays.
- **Layer secrets** (`session_secrets`, `harness_runner::session_secrets_for_root`): a session's secrets come from the materialized layer's `secretspec.toml` (`materialize_path`), never from the home, and its dotenv provider reads only `<layer>/.env` (no cwd fallback). The resolver reads by path, so `LayerManifests::copy` first copies `secretspec.toml`, its `extends` chain (confined to the layer, at most 64 manifests of 1 MiB) and `.env` into a private 0700 dir through `beneath::Root::read_file` with no link followed; a link, an escape or a non-regular file gives the session no secrets and a log line. The `env` provider admits only the names `RIG_AGENT_RUNTIME_SECRETS` lists for where the layer came from (`LayerOrigin`) and who created the session (`session_origin::session_tenants`). A key is `TENANT|REPO[@sha256:<64hex>]` (`OriginKey`), e.g. `label:agency|repo.slopkit.dev/agency-*=A,B;operator|repo.slopkit.dev/x@sha256:…=C`. `TENANT` is `operator` (the administrative token, or the runtime itself), `trigger:<agent>:<provider>:<route>` (a session a trigger without a bearer created, `session_origin::TRIGGER_TENANT_PREFIX`; production grants `slack-agent` its Slack and DeepSeek keys this way and nothing else), `jwt:<jti>` (that JWT or any token minted under it: `TokenTree::tenants_of` walks the chain), `label:<label>` (every token under a root token with that label; only the administrative token mints roots, so a label cannot be forged, and it survives a root rotation that keeps the label) or `token:<id>` (an opaque token). A revoked or unknown jti has no tenant. Agency's sessions are created by `agency/<role>` children of its `agency` root, so production keys name `operator` and `label:agency`. `REPO` is an exact `host/path`, a `prefix*` matching within one path segment only (`agency-*` never matches `agency-x/y`), or `*`; it is matched against the `pull` rows whose `materialize_store_path` is the layer (`pulls_of_materialize`), and a recorded ref with a `.`, `..` or empty segment names no repository (`plain_repository`). A root runtime never matches the agent name a client sends; it refuses keys without a tenant, bare names, malformed keys and `*` without `RIG_AGENT_RUNTIME_SECRETS_ALL_TENANTS=1` at start (`check_runtime_secrets_config`). Unset, a root runtime admits none and one that is not root admits all; off root bare agent names still match. Webhook provider secrets and trigger handlers take the same path.
- **File secrets.** `secrets.CODEX_AUTH = { file = ".codex/auth.json"; mode = "0600"; }` keeps the secret in the manifest and adds it to `secretFiles.json`; the runtime writes the winning value to `$HOME/<file>` with that mode at every start and resume and does not export it as env. Paths that leave the home or cross a symlink are refused. A tool may refresh the file; the refresh is not written back and the next start overwrites it.

## Secret guard

The opt-in `secret-guard` layer wraps session processes with `LD_PRELOAD`; the runtime holds
the real-to-fake map, and a process sees fakes unless its id is on the layer's privileged list
(`harness:` / `service:` ids; other layers and agents may change it). The engine's
secret submodule stays `description` / `required` / `default`; the layer extends
`secrets.*.secret`. The default list (`layers/secret-guard/default.nix`) names the processes
whose own TLS the wrap cannot rewrite, such as Bun `--compile` binaries with a static
BoringSSL. Flue uses a dynamic libssl, so exec/stdio/`SSL_write` covers it and it stays
unprivileged. An MCP server is a child of the harness and gets what the harness passes on:
under OpenCode and Claude Code, which are privileged, the real values. There is no MITM
proxy. `rig shell --raw-secrets` gets the real env and no preload.

## Triggers

Agents and layers both declare triggers, many per agent or layer. Vendor layers
(`slack-triggers`, `gitlab-triggers`, `github-triggers`) own auth and the trigger kinds they
expose, and the webhook endpoint shape is theirs. An optional Mustache `session` names the
upserted session (Slack: `{{payload.team_id}}-{{payload.event.channel}}`). Specs:
[layer triggers](../superpowers/specs/2026-09-12-layer-triggers-design.md),
[trigger session identity](../superpowers/specs/2026-09-13-trigger-session-identity-design.md).

A provider that signs the time of sending sets `auth.hmac.timestamp` (`header`, in Unix seconds;
`toleranceSeconds`, default 300). The runtime then refuses a request dated further from its own
clock with the same `401` as a bad signature, before any session exists. Composition fails when
`hmac.message` does not contain that header, because a time nobody signed can be rewritten.
Replays inside the window are the kind's `dedup`.

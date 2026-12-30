---
name: rig-layer-authoring
description: "Use when adding or changing a rig layer (`layers/`) or agent (`agents/`) and the skills, models, tools, hooks, triggers, secrets or env it declares; a harness (`modules/harness/`, `layers/{opencode,claude-code,codex,flue}`); or a capability or option in `modules/agent/`."
---

# Authoring layers, agents and harnesses

What each capability does, the harness table and the hook payloads per surface:
[`docs/architecture/layers.md`](../../../docs/architecture/layers.md). Session-side behaviour
(context, env, services, `tty`): [`docs/architecture/sessions.md`](../../../docs/architecture/sessions.md).

## Rules

- **Composition lives in Nix.** New layer data goes through the module options in
  `modules/agent/` and comes out of `lib.eval` / materialize. The CLI and runtime read the
  result; they never merge layers or patch generated files.
- **A harness is a module.** Add a harness as a module in `modules/harness/` (or a composed
  layer, as OpenCode, Claude Code and Codex are). Never special-case a tool in
  `materialize.nix`.
- **Defining a skill is enough.** Each harness installs the canonical `skills/<name>/` tree
  itself; add no per-harness copies and no hand-written `opencode.json`. GitHub skills pin
  `rev` plus an SRI `hash`; rig never runs `npx skills add`.
- **Models are portable.** A model provider layer declares `models.*`; harness modules map it
  into vendor config.
- **Layer `tools` are harness tools, not MCP.** The attr key is the tool name
  (`slack-send-message`); the source default-exports `{ description, input, execute }`.
  `disableNativeTools` denies the harness's built-in tools and keeps collected layer tools.
- **A tool's card comes with its layer.** `chatModules = [ ./cards.tsx ]` draws the layer's
  tool calls on the session page; never add a product's tool to the runtime or to
  `@slopkit/chat`. Only an image pulled from a trusted registry gets its cards
  ([layers](../../../docs/architecture/layers.md#cards-for-a-layers-tools)).
- **Hooks fail open.** A portable hook treats a missing `KIT_HOOK_META` field as "no detail"
  and never blocks on it; a surface that cannot block (`tool.before` on Flue) skips the hook
  instead of faking it.
- **The runtime names no env or secret.** A layer declares the secrets it needs, and
  `contextEnv` for each `CI_*`-style variable it wants from `context.json`; the runtime
  hardcodes no secret name, `CI_*` key or forge host.
- **The harness runner stays harness-agnostic.** Harness-specific knowledge (`@flue`, Node
  layouts, wrapper scripts) lives in that harness's layer.
- Never `imports = config.…`. An optional sibling `layers/<name>/devenv.nix` guards its
  options with `config = lib.mkIf config.agent.layers.<name>.enable { … }`; the repo-root
  devenv does not import it.
- Agents that need Python or another language list it themselves; `base` stays minimal and
  `shell` only adds `bashInteractive`.
- Webhook endpoint shapes and trigger auth belong to the vendor trigger layer. User-facing
  trigger docs go on the rig website (`slopkit/rig-website`), not in this repo.

## Checking a change

- Composition and materialize are proven by flake `checks` (`bun run test:nix`, which runs
  `scripts/test-nix.sh`); those checks depend only on Nix, never on the Rust crates.
- `rig agent build <agent>` builds both `agents-<name>` and `agents-<name>-root`, the two
  outputs the runtime's `nix` backend needs, so one build validates the whole image.

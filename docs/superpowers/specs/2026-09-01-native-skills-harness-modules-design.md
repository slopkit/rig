# Native skills and harness modules

Date: 2026-09-01  
Status: accepted (implemented)

## Problem

Skills were a list field on layers. OpenCode discovered them through ad-hoc
symlinks plus a **layer-owned** `opencode.json` (`"skills": ["~/skills"]`,
provider block, plugin path). Hook plugins only appeared when materialize was
called with `harness = "opencode"`. Adding a harness meant more special cases
in `materialize.nix` and more vendor files in layers.

## Decision

1. **Skills are a native composed entity.** Layers still *declare* them
   (`skills`). `lib.eval` collects them onto the agent
   (`agent.skills`, later compose entry wins on the same skill name). Canonical
   files always land at `$out/skills/<name>/`.

2. **Models are portable.** Layers declare `models.default` and
   `models.providers.<id>` (kind, baseURL, apiKeyEnv, model names). They do
   **not** ship harness JSON. The harness module that consumes the agent maps
   `models.default` into its own config, so the agent module does not hardcode a
   model. Flue writes `harness.json` `model` and its service exposes that value as
   `FLUE_MODEL`, and it writes `harness.json` `providers` so the service can register a
   layer's provider and model ids with Pi
   ([as built](./2026-09-07-flue-session-service-design.md#as-built-9e1c2e8),
   [providers](./2026-09-07-flue-session-service-design.md#as-built-806702d)).

3. **Each harness is a module** under `modules/harness/`. A harness receives
   the composed agent (`skills`, `hooks`, `models`) and returns:
   - `files` — generated config / plugins
   - `skillLinks` — destinations that should symlink to canonical `$out/skills`

4. **Materialize applies every supported harness.** There is no
   `harness = "" | "opencode"` content split. `packages.opencode` is an alias
   of `default`. `rig build --harness <name>` still accepts a known harness
   for compatibility; the derivation already contains all of them.

## Supported harnesses (v1)

| Module | Skill install | Config generated from |
|---|---|---|
| `opencode` | `.config/opencode/skills`, `.agents/skills`; `opencode.json` `"skills": ["~/skills"]` | models → provider/model; hooks → `harness/opencode/opencode-kit-hooks.js` + `plugin` |
| `claude` | `.claude/skills` | hooks → `.claude/settings.json` (`PreToolUse`, …) |
| `flue` (added 2026-10-08) | `.flue/skills` | `models.default` → `harness.json` `model`, served as `FLUE_MODEL`; `models.providers` → `harness.json` `providers`, registered with Pi by the service; hooks → `harness.json` `hooks` (`session.start`, `prompt.submit`, `session.idle`, `tool.after`; `tool.before` unsupported, not faked) |

The `flue` module stays inert unless the agent composes the `flue` layer. Its
hook ids and `KIT_HOOK_META` payload as built:
[Flue hooks and session tokens](./2026-10-08-flue-hooks-and-session-tokens-design.md).

Further adapters (Cursor, Windsurf, Pi, Codex) stay on the roadmap — add a
module, do not extend `materialize.nix` with per-tool conditionals.

## Layer rules

- Declare skills, hooks, and models. Do **not** add `files."opencode.json"` or
  other harness-owned paths.
- Harness files are written after layer files and own those paths.

## Tests

Umbrella flake check `harness-modules`: default agent packages expose every
harness skill link and generated config (including DeepSeek → OpenCode
provider mapping without a layer `opencode.json`).

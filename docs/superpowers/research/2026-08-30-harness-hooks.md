# Research: cross-harness agent hooks

Date: 2026-08-30  
Purpose: Define a harness-neutral hook surface for kit layers; materialize per harness.

## Widely shared events (portable core)

Across Claude Code, Cursor, VS Code agents, Windsurf/Cascade, Factory Droid, and OpenCode, these recur:

| Portable event | Typical meaning | OpenCode | Claude Code | Cursor / others |
|---|---|---|---|---|
| **session start** | Session begins / resumes | `session.created` / status via `event` | `SessionStart` | `SessionStart` / similar |
| **session end / idle** | Done or idle | `session.idle`, `session.deleted` | `SessionEnd`, `Stop` | `stop` / post-response |
| **prompt submit** | User message before model | `chat.message` | `UserPromptSubmit` | `beforeSubmitPrompt` |
| **pre tool** | Before tool runs (may block/rewrite) | `tool.execute.before` | `PreToolUse` | `beforeShellExecution` / pre-MCP |
| **post tool** | After tool succeeds | `tool.execute.after` | `PostToolUse` | `afterFileEdit` / post-command |
| **permission** | Ask/allow/deny | `permission.ask` | `PermissionRequest` | varies |

**v1 portable kit hook ids** (map → harness):  
`session.start`, `session.idle`, `session.end`, `prompt.submit`, `tool.before`, `tool.after`, `permission.ask`.

## OpenCode (v1 materialization target)

Plugins: JS/TS module exporting hooks ([opencode.ai/docs/plugins](https://opencode.ai/docs/plugins/)).

Key hooks: `event` (session.*), `tool.execute.before` / `.after`, `permission.ask`, `chat.message`, `chat.params`, `command.execute.before`, compaction hooks.

Install: project/plugin path per OpenCode config — kit writes a generated plugin under the agent skill/runtime dir and registers it for the active harness.

## Other harnesses → roadmap

| Harness | Config shape | Status |
|---|---|---|
| **Claude Code** | `.claude/settings.json` `hooks` (command/http/…) | Roadmap adapter |
| **Cursor** | hooks JSON (beforeShellExecution, …) | Roadmap |
| **VS Code agents** | Claude-compatible hook format (preview) | Roadmap |
| **Windsurf Cascade** | Cascade hook names | Roadmap |
| **Pi** | Extensions / RPC events | Roadmap |
| **Codex** | hooks.json / components (via adapters) | Roadmap |

Reference: Hookshot-style unified handlers map Stop/PreToolUse/PostToolUse/UserPromptSubmit across Claude/Cursor/Windsurf/Factory.

## Kit design implication

Layers declare **portable hooks** + scripts/commands. A **hooks module** maps them into harness-native files (v1: OpenCode plugin). Unknown harness → skip or warn; never silently invent.

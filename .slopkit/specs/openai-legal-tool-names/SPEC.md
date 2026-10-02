# OpenAI-legal harness tool names

Status: draft (kit::task). Scope: harness tool names must match `^[a-zA-Z0-9_-]+$` so DeepSeek (OpenAI Chat Completions) accepts them. Rename `slack.send-message` to `slack-send-message`.

## Problem

A Slack mention on `slack-agent` reached `opencode run` with `deepseek-chat` and died immediately:

```
Error: Invalid 'tools[0].function.name': string does not match pattern. Expected a string that matches the pattern '^[a-zA-Z0-9_-]+$'.
```

Session `eeb10c14-fdce-4d58-9b81-6b09791ec16b`. Eyes still worked. The mention prompt never ran.

`slack-agent` sets `disableNativeTools`, so the only tool OpenCode sends is the layer tool. The Nix attr key `slack.send-message` is the function name. DeepSeek rejects the `.`.

## Solution

`evalKit` rejects a collected tool name that does not match `[a-zA-Z0-9_-]+` (Nix `builtins.match` is whole-string). Throw during eval, same as unknown trigger kinds, so a dotted name fails the build instead of the live Slack call.

Rename the slack-chat tool to `slack-send-message`. That is the smallest legal spelling of the old id. Hyphens and underscores stay allowed. Update the plugin key, permission allow, mention prompt, layer copy, and the slack-agent flake check. No alias for the dotted name.

## Testing

A synthetic agent whose stack has `tools."bad.tool"` makes `evalKit` fail (`tryEval.success == false`). `slack-agent` materializes `.opencode/tools/slack-send-message.ts`, kit-tools plugin key `"slack-send-message"`, `permission["slack-send-message"] == "allow"`, and a mention prompt that names `slack-send-message`.

## Out of scope

- Mapping a dotted Nix attr to a different function name.
- Changing OpenCode native tool names.
- A live Slack mention (operator work after publish).

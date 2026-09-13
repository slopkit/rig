---
title: OpenAI-legal harness tool names
status: "status::draft"
kind: task
spec: openai-legal-tool-names
---
# Task: OpenAI-legal harness tool names

Read `.slopkit/specs/openai-legal-tool-names/SPEC.md` first.

## Goal

DeepSeek must accept `slack-agent` tools. `evalKit` rejects names outside `[a-zA-Z0-9_-]+`. The Slack reply tool is `slack-send-message`.

## Done when

- `nix build .#checks.x86_64-linux.tools-illegal-name` passes (dotted `bad.tool` fails eval).
- `nix build .#checks.x86_64-linux.slack-agent` passes with plugin key, permission, dest file, and mention prompt all `slack-send-message`.

---
name: agentfile-base
description: Core conventions for Agentfile-composed agents — layered skills, MCP, and secretspec.
---

# Agentfile base

You are running inside an **Agentfile** environment: capabilities arrive as ordered layers
(`repo.slopkit.dev/base:latest` → service packs → agent-specific overlays), similar to Docker image layers or Nix modules.

## Rules

1. Prefer tools and skills contributed by active layers over inventing parallel workflows.
2. Never print or log secret values. Secrets are declared in SecretSpec and injected via scopes.
3. Your harness starts each layer's MCP servers. When it offers their tools, prefer them for forge/API work.
4. When a layer is missing for a task (e.g. need GitLab but only GitHub is stacked), say so and stop.

## Layout

- `$AGENT_SKILLS_PATH` — materialized skills from the active stack
- `$AGENT_MCP_CONFIG` — MCP server definitions for the active stack
- `$AGENTFILE_STACK` — comma-separated layer names in merge order

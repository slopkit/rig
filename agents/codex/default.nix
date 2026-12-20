# Agent: Codex on the common development layers (the same set as claude-code).
{ lib, layers, ... }:
{
  agent = {
    name = "codex";
    description = "OpenAI Codex over ACP (codex-acp) with a codex terminal, on the common development toolchain.";
    # No git-ssh: its required key would block a box agent that works in a
    # T3 worktree.
    compose = [
      layers."secret-guard"
      layers.shell
      layers.git
      layers.codex
      layers.node
      layers.python
      layers.rust
      layers.go
      layers.forge
      layers."unix-tools"
      layers."build-tools"
    ];
  };
}

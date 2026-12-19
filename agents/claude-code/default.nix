# Agent: Claude Code on the common development layers.
{ lib, layers, ... }:
{
  agent = {
    name = "claude-code";
    description = "Claude Code over ACP (claude-agent-acp) with a claude terminal, on the common development toolchain.";
    compose = [
      layers."secret-guard"
      layers.shell
      layers.git
      layers."claude-code"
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

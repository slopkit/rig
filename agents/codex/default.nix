# Agent: Codex over ACP with a general dev toolchain.
{ lib, layers, ... }:
{
  agent = {
    name = "codex";
    description = "OpenAI Codex (codex-acp) with git over SSH, Node, Python and common CLI and build tools.";
    compose = [
      layers."secret-guard"
      layers.shell
      layers.git
      layers."git-ssh"
      layers.codex
      layers.node
      layers.python
      layers."unix-tools"
      layers."build-tools"
    ];
  };
}

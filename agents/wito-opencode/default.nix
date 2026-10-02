# Agent: personal OpenCode setup — DeepSeek + OpenRouter, browser, dev CLI toolchain.
{ lib, layers, ... }:
{
  agent = {
    name = "wito-opencode";
    description = "Personal OpenCode setup: DeepSeek + OpenRouter, browser automation, and a reusable dev CLI toolchain.";
    compose = [
      layers."secret-guard"
      layers.shell
      layers.git
      layers."git-ssh"
      layers.opencode
      layers.deepseek
      layers.openrouter
      layers."agent-browser"
      layers.node
      layers.rust
      layers.python
      layers.go
      layers.kubernetes
      layers.forge
      layers.containers
      layers."secret-tools"
      layers."unix-tools"
      layers."build-tools"
      layers.android
    ];
  };
}

# Layer: DeepSeek provider for OpenCode (API key via secretspec).
{ lib, pkgs, ... }:
{
  agent.layers.deepseek = {
    enable = lib.mkDefault false;
    description = "DeepSeek API for OpenCode; DEEPSEEK_API_KEY from secretspec.";
    secretspec = ./secretspec.toml;
    sandbox = {
      network.allow = [
        { domain = "api.deepseek.com"; }
        { domain = "*.deepseek.com"; }
      ];
      fs.writeAllow = [ "/workspace" ];
    };
    # OpenCode CLI on session PATH (kit shell / attach root).
    packages = [ pkgs.opencode ];
    files."opencode.json" = {
      source = ./opencode.json;
      mergeable = false;
    };
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
  };
}

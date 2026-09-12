# Layer: DeepSeek model provider (API key via secretspec).
{ lib, pkgs, ... }:
{
  agent.layers.deepseek = {
    enable = lib.mkDefault false;
    description = "DeepSeek API; DEEPSEEK_API_KEY from secretspec. Harnesses map models.* to vendor config.";
    secrets = {
      DEEPSEEK_API_KEY = {
        description = "DeepSeek API key (https://platform.deepseek.com)";
        required = true;
        secret = true;
      };
    };
    sandbox = {
      network.allow = [
        { domain = "api.deepseek.com"; }
        { domain = "*.deepseek.com"; }
      ];
      fs.writeAllow = [ "/workspace" ];
    };
    # OpenCode CLI on session PATH (rig shell / attach root).
    packages = [ pkgs.opencode ];
    models = {
      default = "deepseek/deepseek-chat";
      providers.deepseek = {
        name = "DeepSeek";
        kind = "openai-compatible";
        baseURL = "https://api.deepseek.com/v1";
        apiKeyEnv = "DEEPSEEK_API_KEY";
        models = {
          deepseek-chat = { name = "DeepSeek Chat"; };
          deepseek-reasoner = { name = "DeepSeek Reasoner"; };
        };
      };
    };
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
  };
}

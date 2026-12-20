# Layer: DeepSeek model provider (API key via secretspec).
{ lib, ... }:
{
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
    models = {
      default = "deepseek/deepseek-v4-flash";
      providers.deepseek = {
        name = "DeepSeek";
        kind = "openai-compatible";
        baseURL = "https://api.deepseek.com/v1";
        apiKeyEnv = "DEEPSEEK_API_KEY";
        models = {
          deepseek-v4-flash = { name = "DeepSeek V4 Flash"; };
          deepseek-v4-pro = { name = "DeepSeek V4 Pro"; };
        };
      };
    };
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
}

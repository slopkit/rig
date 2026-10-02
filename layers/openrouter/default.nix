# Layer: OpenRouter model provider (OpenAI-compatible) + API key secret.
{ lib, ... }:
{
    description = "OpenRouter provider (OpenAI-compatible); OPENROUTER_API_KEY from secretspec.";
    secrets = {
      OPENROUTER_API_KEY = {
        description = "OpenRouter API key (https://openrouter.ai/keys)";
        required = true;
        secret = true;
      };
    };
    sandbox = {
      network.allow = [
        { domain = "openrouter.ai"; }
        { domain = "*.openrouter.ai"; }
      ];
      fs.writeAllow = [ "/workspace" ];
    };
    models = {
      providers.openrouter = {
        name = "OpenRouter";
        kind = "openai-compatible";
        baseURL = "https://openrouter.ai/api/v1";
        apiKeyEnv = "OPENROUTER_API_KEY";
        models = {
          "deepseek/deepseek-chat" = { name = "DeepSeek Chat (OpenRouter)"; };
          "deepseek/deepseek-reasoner" = { name = "DeepSeek Reasoner (OpenRouter)"; };
          "deepseek/deepseek-v4-flash-latest" = { name = "DeepSeek V4 Flash (OpenRouter)"; };
          "stealth/ox-alpha" = { name = "Ox Alpha (OpenRouter)"; };
          "openai/gpt-6-astra" = { name = "GPT-6 Astra (OpenRouter)"; };
        };
      };
    };
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
}

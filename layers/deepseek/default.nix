# Layer: DeepSeek model provider (API key via secretspec).
{ ... }:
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
      # https://api-docs.deepseek.com/quick_start/pricing, 2026-12-29. A
      # cache miss is billed as input; writing the cache is free. Chinese
      # public holidays are off-peak and not modelled.
      models =
        let
          hours = [
            "01:00-04:00"
            "06:00-10:00"
          ];
        in
        {
          deepseek-v4-flash = {
            name = "DeepSeek V4 Flash";
            cost = {
              input = 0.15;
              output = 0.6;
              cacheRead = 0.003;
              peak = {
                inherit hours;
                input = 0.3;
                output = 1.2;
                cacheRead = 0.006;
              };
            };
          };
          deepseek-v4-pro = {
            name = "DeepSeek V4 Pro";
            cost = {
              input = 0.66;
              output = 1.98;
              cacheRead = 0.022;
              peak = {
                inherit hours;
                input = 1.32;
                output = 3.96;
                cacheRead = 0.044;
              };
            };
          };
        };
    };
  };
  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}

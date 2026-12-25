# Layer: Anthropic model provider (API key via secretspec).
_: {
  description = "Anthropic API; ANTHROPIC_API_KEY from secretspec. Harnesses map models.* to vendor config.";
  secrets.ANTHROPIC_API_KEY = {
    description = "Anthropic API key (https://platform.claude.com)";
    required = true;
    secret = true;
  };
  sandbox.network.allow = [ { domain = "api.anthropic.com"; } ];
  models = {
    default = "anthropic/claude-haiku-5-5";
    providers.anthropic = {
      name = "Anthropic";
      kind = "anthropic";
      apiKeyEnv = "ANTHROPIC_API_KEY";
      models = {
        claude-haiku-5-5.name = "Claude Haiku 5.5";
        claude-sonnet-5-5.name = "Claude Sonnet 5.5";
        claude-opus-5-5.name = "Claude Opus 5.5";
      };
    };
  };
}

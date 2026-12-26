{
  description = "rig layer: openrouter — OpenRouter model provider + API key secret";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

{
  description = "rig layer: openrouter — OpenRouter model provider + API key secret";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

{
  description = "rig layer: anthropic — model provider + API key secret";
  outputs = _: {
    layer = import ./default.nix;
  };
}

{
  description = "rig layer: deepseek — model provider + API key secret";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

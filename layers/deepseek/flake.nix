{
  description = "rig layer: deepseek — model provider + API key secret";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

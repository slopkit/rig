{
  description = "rig layer: secret-tools — sops, age, vals";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

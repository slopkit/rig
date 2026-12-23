{
  description = "rig layer: secret-tools — sops, age, vals";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

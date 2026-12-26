{
  description = "rig layer: python — Python 3, pip, Poetry";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

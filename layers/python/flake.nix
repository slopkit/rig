{
  description = "rig layer: python — Python 3, pip, Poetry";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

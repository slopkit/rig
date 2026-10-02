{
  description = "rig layer: go — Go toolchain and gopls";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

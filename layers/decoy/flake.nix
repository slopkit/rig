{
  description = "rig layer: decoy";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

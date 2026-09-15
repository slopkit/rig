{
  description = "rig layer: base — shared agent runtime conventions";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

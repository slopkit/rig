{
  description = "rig layer: jetlag";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

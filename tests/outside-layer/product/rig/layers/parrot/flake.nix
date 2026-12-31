{
  description = "rig layer: parrot";
  outputs = _: {
    layer = import ./default.nix;
  };
}

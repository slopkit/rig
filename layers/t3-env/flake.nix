{
  description = "rig layer: t3-env — what T3 Code's SSH launcher and server need in a rig session";
  outputs = _: {
    layer = import ./default.nix;
  };
}

{
  description = "rig layer: heckle-triggers — Heckle webhook trigger provider";
  outputs = _: {
    layer = import ./default.nix;
  };
}

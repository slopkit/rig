{
  description = "rig layer: rea — REA with Ghidra, JDK 25 and procps, and the pinned reverse-engineer-anything skill";
  outputs = _: {
    layer = import ./default.nix;
  };
}

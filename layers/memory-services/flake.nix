{
  description = "rig layer: memory-services — the mem and `ask` session services, for any harness";
  outputs = _: {
    layer = import ./default.nix;
  };
}

{
  description = "rig layer: rea-demo-fixture — the demo binary for agents/rea-demo";
  outputs = _: {
    layer = import ./default.nix;
  };
}

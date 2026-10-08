{
  description = "rig layer: echo — scripted ACP harness for local UI work";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

{
  description = "rig layer: careful — gstack's destructive-command check as an always-on tool.before hook";
  outputs = _: {
    layer = import ./default.nix;
  };
}

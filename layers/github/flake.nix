{
  description = "rig layer: github — forge skill, MCP, secrets, sandbox";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

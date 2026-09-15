{
  description = "rig layer: gitlab — forge skill, MCP, secrets, sandbox";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

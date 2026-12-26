{
  description = "rig layer: gitlab — forge skill, MCP, secrets, sandbox";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

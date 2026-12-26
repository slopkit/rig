{
  description = "rig layer: diagram-design — the pinned upstream diagram skill, its checks, exporter and MCP server";
  outputs = _: {
    layer = import ./default.nix;
  };
}

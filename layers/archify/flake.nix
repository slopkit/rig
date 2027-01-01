{
  description = "rig layer: archify — the pinned upstream PR and code-analysis skills, their wrappers, MCP server and browser check";
  outputs = _: {
    layer = import ./default.nix;
  };
}

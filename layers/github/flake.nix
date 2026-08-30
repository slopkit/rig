{
  description = "kit layer: github — forge skill, MCP, secrets, sandbox";
  outputs = { self, ... }: {
    kitLayers.github = import ./default.nix;
    kitLayerMeta.github = {
      name = "github";
      description = "GitHub forge integration: workflow skill, MCP server, and GITHUB_* secrets.";
      depends = [ "git" ];
    };
  };
}

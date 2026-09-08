{
  description = "rig layer: gitlab — forge skill, MCP, secrets, sandbox";
  outputs = { self, ... }: {
    kitLayers.gitlab = import ./default.nix;
    kitLayerMeta.gitlab = {
      name = "gitlab";
      description = "GitLab forge integration: workflow skill, MCP server, and GITLAB_* secrets.";
      depends = [ "git" ];
    };
  };
}

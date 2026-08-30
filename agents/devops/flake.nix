{
  description = "kit agent: devops — GitLab + GitHub forge stack";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.kit.url = "path:../../modules/agent";
  inputs.kit.inputs.nixpkgs.follows = "nixpkgs";
  inputs.layer-base.url = "path:../../layers/base";
  inputs.layer-git.url = "path:../../layers/git";
  inputs.layer-gitlab.url = "path:../../layers/gitlab";
  inputs.layer-github.url = "path:../../layers/github";

  outputs =
    { self
    , nixpkgs
    , kit
    , layer-base
    , layer-git
    , layer-gitlab
    , layer-github
    }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      layerModules = [
        layer-base.kitLayers.base
        layer-git.kitLayers.git
        layer-gitlab.kitLayers.gitlab
        layer-github.kitLayers.github
      ];
      agentModule = import ./default.nix;
    in
    {
      kitAgent = {
        name = "devops";
        description = "Cross-forge devops agent: GitLab and GitHub skills, MCP, and secrets.";
        stack = [ "base" "gitlab" "github" ];
      };

      packages = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = kit.lib.materializeAgent {
            inherit pkgs layerModules agentModule;
            harness = "";
          };
          opencode = kit.lib.materializeAgent {
            inherit pkgs layerModules agentModule;
            harness = "opencode";
          };
        }
      );
    };
}

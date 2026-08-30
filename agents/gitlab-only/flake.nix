{
  description = "kit agent: gitlab-only — GitLab-focused stack";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.kit.url = "path:../../modules/agent";
  inputs.kit.inputs.nixpkgs.follows = "nixpkgs";
  inputs.layer-base.url = "path:../../layers/base";
  inputs.layer-git.url = "path:../../layers/git";
  inputs.layer-gitlab.url = "path:../../layers/gitlab";

  outputs =
    { self
    , nixpkgs
    , kit
    , layer-base
    , layer-git
    , layer-gitlab
    }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      layerModules = [
        layer-base.kitLayers.base
        layer-git.kitLayers.git
        layer-gitlab.kitLayers.gitlab
      ];
      agentModule = import ./default.nix;
    in
    {
      kitAgent = {
        name = "gitlab-only";
        description = "GitLab-focused agent without GitHub layer.";
        stack = [ "base" "gitlab" ];
      };

      packages = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = kit.lib.materializeAgent {
            inherit pkgs layerModules agentModule;
            harness = "";
          };
        }
      );
    };
}

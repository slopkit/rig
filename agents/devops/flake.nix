{
  description = "rig agent: devops — GitLab + GitHub forge stack";

  # Monorepo: import engine + layers (avoid path: flake inputs / mutable locks).
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self
    , nixpkgs
    }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      layerModules = [
        (import ../../layers/base/default.nix)
        (import ../../layers/secret-guard/default.nix)
        (import ../../layers/git/default.nix)
        (import ../../layers/gitlab/default.nix)
        (import ../../layers/github/default.nix)
      ];
      agentModule = import ./default.nix;
      materialize = { pkgs }:
        (import ../../modules/agent/lib.nix { inherit pkgs; lib = pkgs.lib; }).materializeAgent {
          inherit layerModules agentModule;
        };
      sessionRoot = { pkgs }:
        (import ../../modules/agent/lib.nix { inherit pkgs; lib = pkgs.lib; }).sessionRootAgent {
          inherit layerModules agentModule;
        };
    in
    {
      kitAgent = {
        name = "devops";
        description = "Cross-forge devops agent: GitLab and GitHub skills, MCP, and secrets.";
        stack = [ "secret-guard" "gitlab" "github" ];
      };

      packages = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = materialize { inherit pkgs; };
          opencode = materialize { inherit pkgs; };
          root = sessionRoot { inherit pkgs; };
        }
      );
    };
}

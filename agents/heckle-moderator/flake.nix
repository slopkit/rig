{
  description = "rig agent: heckle-moderator — judges held Heckle comments and posts signed verdicts";

  # Monorepo: import engine + layers (avoid path: flake inputs / mutable locks).
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      layerModules = {
        base = import ../../layers/base/default.nix;
        deepseek = import ../../layers/deepseek/default.nix;
        heckle-triggers = import ../../layers/heckle-triggers/default.nix;
        heckle-moderator = import ../../layers/heckle-moderator/default.nix;
      };
      agentModule = import ./default.nix;
      materialize =
        { pkgs }:
        (import ../../modules/agent/lib.nix {
          inherit pkgs;
          lib = pkgs.lib;
        }).materializeAgent
          {
            inherit layerModules agentModule;
          };
      sessionRoot =
        { pkgs }:
        (import ../../modules/agent/lib.nix {
          inherit pkgs;
          lib = pkgs.lib;
        }).sessionRootAgent
          {
            inherit layerModules agentModule;
          };
    in
    {
      agent = agentModule;

      lib = { inherit materialize sessionRoot; };

      packages = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = materialize { inherit pkgs; };
          root = sessionRoot { inherit pkgs; };
        }
      );
    };
}

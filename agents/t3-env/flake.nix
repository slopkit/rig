{
  description = "rig agent: t3-env — home session for T3 Code over SSH";

  # Monorepo: import engine + layers (avoid path: flake inputs / mutable locks).
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    {
      nixpkgs,
      ...
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      layerModules = {
        base = import ../../layers/base/default.nix;
        "secret-guard" = import ../../layers/secret-guard/default.nix;
        shell = import ../../layers/shell/default.nix;
        git = import ../../layers/git/default.nix;
        "unix-tools" = import ../../layers/unix-tools/default.nix;
        "fhs-loader" = import ../../layers/fhs-loader/default.nix;
        "t3-env" = import ../../layers/t3-env/default.nix;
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

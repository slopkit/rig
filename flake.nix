{
  description = "SlopKit Rig monorepo";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { self, nixpkgs }:
    let
      engine = (import ./modules/agent/flake.nix).outputs { self = ./modules/agent; inherit nixpkgs; };
      workspace = engine.lib.workspace {
        self = ./.;
        rig = engine;
        inherit nixpkgs;
      };
    in {
      inherit (engine) lib modules;
      layers = workspace.layers;
      rig = workspace.rig;
      packages = workspace.packages;
      checks = engine.checks;
    };
}

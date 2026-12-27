{
  description = "rig agent: marketing-skills-demo — marketing-skills layer on OpenCode + OpenRouter";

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
        node = import ../../layers/node/default.nix;
        "marketing-skills" = import ../../layers/marketing-skills/default.nix;
        opencode = import ../../layers/opencode/default.nix;
        openrouter = import ../../layers/openrouter/default.nix;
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
          opencode = materialize { inherit pkgs; };
          root = sessionRoot { inherit pkgs; };
        }
      );
    };
}

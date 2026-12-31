{
  description = "rig agent: airgap-opencode — bare DeepSeek model for testing prompts";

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
        "airgap-base" = import ../../layers/airgap-base/default.nix;
        base = import ../../layers/base/default.nix;
        opencode = import ../../layers/opencode/default.nix;
        deepseek = import ../../layers/deepseek/default.nix;
      };
      agentModule = import ./default.nix;
      engine =
        pkgs:
        import ../../modules/agent/lib.nix {
          inherit pkgs;
          lib = pkgs.lib;
        };
      materialize = { pkgs }: (engine pkgs).materializeAgent { inherit layerModules agentModule; };
      sessionRoot = { pkgs }: (engine pkgs).sessionRootAgent { inherit layerModules agentModule; };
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

{
  description = "rig agent: rea-demo — the rea layer with a fixture binary on OpenCode with a free OpenRouter model";

  # Monorepo agents import engine + layers (no path: flake inputs — those become
  # mutable locks under git+file://). Published remotes should use github:/git inputs.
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
        rea = import ../../layers/rea/default.nix;
        "rea-demo-fixture" = import ../../layers/rea-demo-fixture/default.nix;
        opencode = import ../../layers/opencode/default.nix;
        openrouter = import ../../layers/openrouter/default.nix;
      };
      agentModule = import ./default.nix;
      materialize =
        { pkgs }:
        (import ../../modules/agent/lib.nix {
          inherit pkgs;
          inherit (pkgs) lib;
        }).materializeAgent
          {
            inherit layerModules agentModule;
          };
      sessionRoot =
        { pkgs }:
        (import ../../modules/agent/lib.nix {
          inherit pkgs;
          inherit (pkgs) lib;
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

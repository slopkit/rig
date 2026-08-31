{
  description = "kit agent: unslop-sample — OpenCode + DeepSeek + unslop + git SSH";

  # Monorepo agents import kit + layers (no path: flake inputs — those become
  # mutable locks under git+file://). Published remotes should use github:/git inputs.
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
        (import ../../layers/shell/default.nix)
        (import ../../layers/git/default.nix)
        (import ../../layers/git-ssh/default.nix)
        (import ../../layers/unslop/default.nix)
        (import ../../layers/deepseek/default.nix)
      ];
      agentModule = import ./default.nix;
      materialize = { pkgs, harness }:
        (import ../../modules/agent/lib.nix { inherit pkgs; lib = pkgs.lib; }).materializeAgent {
          inherit layerModules agentModule harness;
        };
      sessionRoot = { pkgs }:
        (import ../../modules/agent/lib.nix { inherit pkgs; lib = pkgs.lib; }).sessionRootAgent {
          inherit layerModules agentModule;
        };
    in
    {
      kitAgent = {
        name = "unslop-sample";
        description = "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.";
        stack = [ "base" "shell" "git" "git-ssh" "unslop" "deepseek" ];
      };

      packages = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = materialize { inherit pkgs; harness = ""; };
          opencode = materialize { inherit pkgs; harness = "opencode"; };
          root = sessionRoot { inherit pkgs; };
        }
      );
    };
}

{
  description = "rig agent: deepwriter — OpenCode + DeepSeek + unslop + git SSH";

  # Monorepo agents import engine + layers (no path: flake inputs — those become
  # mutable locks under git+file://). Published remotes should use github:/git inputs.
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self
    , nixpkgs
    }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      layerModules = {
        base = import ../../layers/base/default.nix;
        "secret-guard" = import ../../layers/secret-guard/default.nix;
        shell = import ../../layers/shell/default.nix;
        git = import ../../layers/git/default.nix;
        "git-ssh" = import ../../layers/git-ssh/default.nix;
        unslop = import ../../layers/unslop/default.nix;
        opencode = import ../../layers/opencode/default.nix;
        deepseek = import ../../layers/deepseek/default.nix;
      };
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
      agent = agentModule;

      lib = { inherit materialize sessionRoot; };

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

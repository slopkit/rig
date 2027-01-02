{
  description = "rig agent: wito-opencode — personal OpenCode setup with dev CLI toolchain";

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
        "git-ssh" = import ../../layers/git-ssh/default.nix;
        opencode = import ../../layers/opencode/default.nix;
        deepseek = import ../../layers/deepseek/default.nix;
        openrouter = import ../../layers/openrouter/default.nix;
        "agent-browser" = import ../../layers/agent-browser/default.nix;
        chromium = import ../../layers/chromium/default.nix;
        node = import ../../layers/node/default.nix;
        rust = import ../../layers/rust/default.nix;
        python = import ../../layers/python/default.nix;
        go = import ../../layers/go/default.nix;
        kubernetes = import ../../layers/kubernetes/default.nix;
        forge = import ../../layers/forge/default.nix;
        containers = import ../../layers/containers/default.nix;
        "secret-tools" = import ../../layers/secret-tools/default.nix;
        "unix-tools" = import ../../layers/unix-tools/default.nix;
        "build-tools" = import ../../layers/build-tools/default.nix;
        android = import ../../layers/android/default.nix;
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

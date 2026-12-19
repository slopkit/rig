{
  description = "rig agent: codex — OpenAI Codex over ACP on the common development toolchain";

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
        codex = import ../../layers/codex/default.nix;
        node = import ../../layers/node/default.nix;
        python = import ../../layers/python/default.nix;
        rust = import ../../layers/rust/default.nix;
        go = import ../../layers/go/default.nix;
        forge = import ../../layers/forge/default.nix;
        "unix-tools" = import ../../layers/unix-tools/default.nix;
        "build-tools" = import ../../layers/build-tools/default.nix;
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
          root = sessionRoot { inherit pkgs; };
        }
      );
    };
}

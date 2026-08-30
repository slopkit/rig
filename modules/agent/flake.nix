{
  description = "kit composition engine — evalKit + materializeAgent (flake-native)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      kitModules.options = import ./options.nix;

      # System-independent entrypoints that take `pkgs`.
      lib = {
        evalKit = { pkgs, ... }@args:
          (import ./lib.nix { inherit pkgs; lib = pkgs.lib; }).evalKit
            (builtins.removeAttrs args [ "pkgs" ]);
        materializeAgent = { pkgs, ... }@args:
          (import ./lib.nix { inherit pkgs; lib = pkgs.lib; }).materializeAgent
            (builtins.removeAttrs args [ "pkgs" ]);
        forPkgs = pkgs: import ./lib.nix { inherit pkgs; lib = pkgs.lib; };
      };

      # Per-system convenience (same functions + pkgs bound).
      legacyPackages = forAllSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in import ./lib.nix { inherit pkgs; lib = pkgs.lib; }
      );

      checks = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          engine = import ./lib.nix { inherit pkgs; lib = pkgs.lib; };
          # Minimal smoke: options module evaluates empty agent.
          smoke = engine.evalKit {
            layerModules = [ ];
            agentModules = [
              ({ ... }: {
                agent.name = "empty";
                agent.description = "engine smoke";
                agent.stack = [ ];
              })
            ];
            mode = "agent";
          };
        in
        {
          eval-empty = pkgs.runCommand "kit-engine-eval-empty" { } ''
            echo ${smoke.name} > "$out"
          '';
        }
      );
    };
}

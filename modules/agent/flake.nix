{
  description = "rig composition engine — evalKit + materializeAgent (flake-native)";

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
          emptyMat = engine.materializeAgent {
            layerModules = [ ];
            agentModule = ({ ... }: {
              agent.name = "empty";
              agent.description = "engine smoke";
              agent.stack = [ ];
            });
          };
        in
        {
          eval-empty = pkgs.runCommand "kit-engine-eval-empty" { } ''
            echo ${smoke.name} > "$out"
          '';
          empty-harnesses = pkgs.runCommand "kit-engine-empty-harnesses"
            {
              inherit emptyMat;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.harnesses == ["opencode","claude","flue"]' "$emptyMat/agent.json" >/dev/null
              [ -f "$emptyMat/opencode.json" ]
              [ -f "$emptyMat/.claude/settings.json" ]
              [ -f "$emptyMat/harness/opencode/opencode-kit-hooks.js" ]
              # No flue layer in the stack — the flue harness stays inert.
              [ ! -e "$emptyMat/harness.json" ]
              [ ! -e "$emptyMat/services.json" ]
              [ ! -e "$emptyMat/.flue" ]
              jq -e '.skills | index("~/skills")' "$emptyMat/opencode.json" >/dev/null
              touch "$out"
            '';
        }
      );
    };
}

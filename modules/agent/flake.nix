{
  description = "rig composition engine";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      mkLib = pkgs: import ./lib.nix { lib = pkgs.lib; inherit pkgs; };
    in {
      modules.options = import ./options.nix;
      layers = { };
      lib = {
        eval = { pkgs, ... }@args:
          (mkLib pkgs).eval (builtins.removeAttrs args [ "pkgs" ]);
        materializeAgent = { pkgs, ... }@args:
          (mkLib pkgs).materializeAgent (builtins.removeAttrs args [ "pkgs" ]);
        forPkgs = pkgs: mkLib pkgs;
        workspace = import ./workspace.nix {
          lib = nixpkgs.lib;
          pkgs = nixpkgs.legacyPackages.x86_64-linux;
        };
      };
      legacyPackages = forAllSystems (system: mkLib nixpkgs.legacyPackages.${system});
      checks = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          lib = pkgs.lib;
          engine = mkLib pkgs;
          fixture = import ./tests/workspace { inherit lib; };
          workspace = (import ./workspace.nix {
            inherit lib pkgs;
          }) {
            self = ./tests/workspace;
            rig = { };
            inherit nixpkgs;
          };
          remoteWorkspace = (import ./workspace.nix {
            inherit lib pkgs;
          }) {
            self = ./tests/workspace;
            rig = { };
            inherit nixpkgs;
            remote = { layer = fixture.notes; };
          };
          empty = engine.eval { layerModules = { base = fixture.base; }; mode = "layers"; };
          local = engine.eval {
            layerModules = { base = fixture.base; notes = fixture.notes; };
            agentModules = [ fixture.agent ];
            mode = "agent";
          };
          nested = engine.eval {
            layerModules = { base = fixture.base; git = fixture.git; gitlab = fixture.gitlab; };
            agentModules = [ fixture.nestedAgent ];
            mode = "agent";
          };
          cycle = builtins.tryEval ((engine.eval {
            layerModules = { base = fixture.base; a = fixture.a; b = fixture.b; };
            agentModules = [ fixture.cycleAgent ];
            mode = "agent";
          }).compose);
          missing = builtins.tryEval ((engine.eval {
            layerModules = { base = fixture.base; };
            agentModules = [ fixture.missingAgent ];
            mode = "agent";
          }).compose);
          invalid = builtins.tryEval (builtins.deepSeq
            ((import ./workspace.nix { inherit lib pkgs; }) {
              self = ./tests/workspace;
              rig = { };
              inherit nixpkgs;
              invalid = { layer = 1; };
            }).layers true);
          duplicate = builtins.tryEval (builtins.deepSeq
            ((import ./workspace.nix { inherit lib pkgs; }) {
              self = ./tests/workspace;
              rig = { };
              inherit nixpkgs;
              notes = { layer = fixture.notes; };
            }).layers true);
        in {
          workspace-empty = pkgs.runCommand "rig-workspace-empty" { } ''
            test "${empty.base.name}" = base
            touch "$out"
          '';
          workspace-local = pkgs.runCommand "rig-workspace-local" { } ''
            test "${lib.concatStringsSep "," local.compose}" = "base,notes"
            touch "$out"
          '';
          workspace-nested = pkgs.runCommand "rig-workspace-nested" { } ''
            test "${lib.concatStringsSep "," nested.compose}" = "base,git,gitlab"
            touch "$out"
          '';
          workspace-helper = pkgs.runCommand "rig-workspace-helper" { } ''
            test "${workspace.rig.catalog.agents.notes.name}" = notes
            test "${workspace.rig.catalog.layers.notes.name}" = notes
            test "${workspace.rig.layers.notes.description}" = notes
            test "${remoteWorkspace.layers.remote.description}" = notes
            touch "$out"
          '';
          workspace-errors = pkgs.runCommand "rig-workspace-errors"
            {
              cycleOk = builtins.toJSON cycle.success;
              missingOk = builtins.toJSON missing.success;
              invalidOk = builtins.toJSON invalid.success;
              duplicateOk = builtins.toJSON duplicate.success;
            } ''
            test "$cycleOk" = false
            test "$missingOk" = false
            test "$invalidOk" = false
            test "$duplicateOk" = false
            touch "$out"
          '';
        });
    };
}

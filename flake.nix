{
  description = "SlopKit Rig monorepo";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { self, nixpkgs }:
    let
      engine = (import ./modules/agent/flake.nix).outputs { self = ./modules/agent; inherit nixpkgs; };
      workspace = engine.lib.workspace {
        self = ./.;
        rig = engine;
        inherit nixpkgs;
      };
      bundledChecks = system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          catalog = workspace.rig.catalog;
        in {
          bundled-layer-compose = pkgs.runCommand "rig-bundled-layer-compose" { } ''
            test "${workspace.rig.layers.git.name}" = git
            test "${workspace.rig.layers.gitlab.name}" = gitlab
            test "${builtins.concatStringsSep "," workspace.rig.layers.gitlab.compose}" = git
            test "${toString (builtins.length workspace.rig.layers.git.packages)}" -gt 0
            touch "$out"
          '';
          bundled-agent-compose = pkgs.runCommand "rig-bundled-agent-compose" { } ''
            test "${builtins.concatStringsSep "," catalog.agents.devops.compose}" = "base,secretGuard,git,gitlab,github"
            test "${builtins.concatStringsSep "," catalog.agents.deepwriter.compose}" = "base,secretGuard,shell,git,git-ssh,unslop,opencode,deepseek"
            test "${catalog.agents.deepwriter.services.opencode.work.kind}" = acp
            touch "$out"
          '';
        };
    in {
      lib = engine.lib;
      modules = engine.modules;
      rig = workspace.rig;
      packages = workspace.packages;
      checks = builtins.mapAttrs
        (system: checks: checks // bundledChecks system)
        engine.checks;
    };
}

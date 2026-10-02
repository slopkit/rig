{
  description = "SlopKit Rig monorepo";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { self, nixpkgs }:
    let
      engine = (import ./modules/agent/flake.nix).outputs { self = ./modules/agent; inherit nixpkgs; };
      bundledRig = engine // {
        layers.base = import ./layers/base/default.nix;
      };
      workspace = engine.lib.workspace {
        self = ./.;
        rig = bundledRig;
        inherit nixpkgs;
      };
      # Preserve the cross package contract: workspace.crossPackages uses
      # nixpkgs.pkgsCross for cross-compile outputs, and the CLI resolves
      # these as .#cross.<system>.*.
      crossTargets = {
        aarch64-linux = "aarch64-multiplatform";
        x86_64-linux = "gnu64";
        aarch64-darwin = "aarch64-darwin";
        x86_64-darwin = "x86_64-darwin";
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
          bundled-layer-root = pkgs.runCommand "rig-bundled-layer-root" {
            root = workspace.packages.${system}.layers-shell-root;
          } ''
            test -x "$root/bin/bash"
            touch "$out"
          '';
          bundled-agent-compose = pkgs.runCommand "rig-bundled-agent-compose" { } ''
            test "${builtins.concatStringsSep "," catalog.agents.devops.compose}" = "base,secret-guard,git,gitlab,github"
            test "${builtins.concatStringsSep "," catalog.agents.deepwriter.compose}" = "base,secret-guard,shell,git,git-ssh,unslop,opencode,deepseek"
            test "${catalog.agents.deepwriter.services.opencode.work.kind}" = acp
            touch "$out"
          '';
        };
    in {
      lib = engine.lib;
      modules = engine.modules;
      layers = workspace.layers;
      rig = workspace.rig;
      packages = workspace.packages;
      cross = builtins.listToAttrs (map
        (target: {
          name = target;
          value = workspace.crossPackages "x86_64-linux" target;
        })
        (builtins.filter (target: target != "x86_64-linux") (builtins.attrNames crossTargets)));
      checks = builtins.mapAttrs
        (system: checks: checks // bundledChecks system)
        engine.checks;
    };
}

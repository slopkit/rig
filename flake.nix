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
          # `rig publish --all` skips the chromium layer (an hour-long source
          # build that needs more disk than the CI runner has) and the agents
          # that compose it. The flag has to survive the catalog export, hence
          # this check.
          bundled-layer-publish-opt-out = pkgs.runCommand "rig-bundled-layer-publish-opt-out" { } ''
            test "${toString catalog.layers.chromium.publish}" = 0
            test "${toString catalog.layers.base.publish}" = 1
            test "${toString catalog.agents.deepwriter.publish}" = 1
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
          bundled-agent-lifecycle = pkgs.runCommand "rig-bundled-agent-lifecycle"
            {
              agent = workspace.packages.${system}.agents-devops;
              deepwriter = workspace.packages.${system}.agents-deepwriter;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              test -f "$agent/runtime.json"
              jq -e '.lifecycle.idleTimeoutMs == 900000' "$agent/runtime.json" >/dev/null
              jq -e '.lifecycle.recycleAfterMs == 82800000' "$agent/runtime.json" >/dev/null
              jq -e '.lifecycle.keepPaths | type == "array"' "$agent/runtime.json" >/dev/null
              # The claude harness contributes its conversation-state paths to
              # every agent; the opencode layer contributes its data dir.
              jq -e '.lifecycle.keepPaths | index(".claude/projects")' "$agent/runtime.json" >/dev/null
              jq -e '.lifecycle.keepPaths | index("~/.local/share/opencode")' "$deepwriter/runtime.json" >/dev/null
              touch "$out"
            '';
          bundled-worktrunk-layer = pkgs.runCommand "rig-bundled-worktrunk-layer" { } ''
            test "${workspace.rig.layers.worktrunk.name}" = worktrunk
            test "${builtins.concatStringsSep "," workspace.rig.layers.worktrunk.compose}" = git
            test "${toString (builtins.length workspace.rig.layers.worktrunk.packages)}" -gt 0
            test "${toString (builtins.length workspace.rig.layers.worktrunk.skills)}" = 1
            test "${(builtins.head workspace.rig.layers.worktrunk.skills).name}" = worktrunk
            test "${(builtins.head workspace.rig.layers.worktrunk.skills).repo}" = max-sixty/worktrunk
            test "${(builtins.head workspace.rig.layers.worktrunk.skills).rev}" = v0.74.0
            test "${(builtins.head workspace.rig.layers.worktrunk.skills).skill}" = worktrunk
            touch "$out"
          '';
          # Evaluation only: building the layer's browser takes about an hour.
          bundled-hunt-layer = pkgs.runCommand "rig-bundled-hunt-layer" { } ''
            test "${workspace.rig.layers.hunt.name}" = hunt
            test "${builtins.concatStringsSep "," workspace.rig.layers.hunt.compose}" = "node,agent-browser"
            test "${toString (builtins.length workspace.rig.layers.hunt.packages)}" = 1
            test "${(builtins.head workspace.rig.layers.hunt.skills).name}" = hunt
            test -f "${(builtins.head workspace.rig.layers.hunt.skills).path}/SKILL.md"
            test -n "${workspace.rig.layers.hunt.secrets.HUNT_SDK.default}"
            touch "$out"
          '';
          # Evaluation of the pinned decoy and jetlag sources; the packages
          # build in the sandbox (see the layers' pins).
          bundled-decoy-jetlag-layers = pkgs.runCommand "rig-bundled-decoy-jetlag-layers" { } ''
            test "${workspace.rig.layers.decoy.name}" = decoy
            test "${workspace.rig.layers.jetlag.name}" = jetlag
            test "${toString (builtins.length workspace.rig.layers.decoy.packages)}" = 1
            test "${toString (builtins.length workspace.rig.layers.jetlag.packages)}" = 1
            test -f "${builtins.head workspace.rig.layers.decoy.packages}/bin/decoy"
            test -f "${builtins.head workspace.rig.layers.jetlag.packages}/bin/jetlag"
            test -n "${workspace.rig.layers.decoy.secrets.DECOY_SDK.default}"
            test "${builtins.concatStringsSep "," catalog.agents.hunt.compose}" = "base,secret-guard,shell,git,node,chromium,agent-browser,hunt,decoy,jetlag"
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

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
          # The claude-code layer as the runtime starts it: the materialized
          # agent's `harness/claude/acp.sh` on the agent's package PATH, then the
          # ACP `initialize` the runtime sends first. A fake token and no
          # network: `initialize` must not need either. `session/new` is left
          # to a real runner; offline it waits about 20 s on network timeouts.
          bundled-claude-code-layer = pkgs.runCommand "rig-bundled-claude-code-layer"
            {
              agent = workspace.packages.${system}.agents-claude-code;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              test "${builtins.concatStringsSep "," catalog.agents.claude-code.compose}" = "base,secret-guard,shell,git,claude-code,node,python,rust,go,forge,unix-tools,build-tools"
              jq -e '.services.claude == { command: ["bash", "./harness/claude/acp.sh"], env: {}, privileged: true, work: { kind: "acp" } }' "$agent/services.json" >/dev/null
              jq -e '.tty == { command: ["bash", "./harness/claude/tty.sh"], env: {}, service: "claude" }' "$agent/runtime.json" >/dev/null
              grep -q '^CLAUDE_CODE_OAUTH_TOKEN = .*required = false' "$agent/secrets/claude-code.secretspec.toml"
              grep -q '^ANTHROPIC_API_KEY = .*required = false' "$agent/secrets/claude-code.secretspec.toml"
              test -x "$agent/packages/bin/claude"
              test -x "$agent/packages/bin/claude-agent-acp"

              export HOME="$TMPDIR/home" PATH="$agent/packages/bin:$PATH"
              mkdir -p "$HOME"
              cd "$HOME"

              # Neither credential: the service refuses to start and says why.
              if env -u CLAUDE_CODE_OAUTH_TOKEN -u ANTHROPIC_API_KEY \
                bash "$agent/harness/claude/acp.sh" </dev/null 2>err; then
                echo "acp.sh started without credentials" >&2; exit 1
              fi
              grep -q CLAUDE_CODE_OAUTH_TOKEN err

              init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"rig-runtime","version":"0"}}}'
              {
                printf '%s\n' "$init"
                for _ in $(seq 120); do
                  grep -q '"id":1' out 2>/dev/null && break
                  sleep 0.5
                done
              } | CLAUDE_CODE_OAUTH_TOKEN=fake-token timeout 90 bash "$agent/harness/claude/acp.sh" >out 2>err || true
              if ! grep '"id":1' out | jq -e '.result.protocolVersion == 1 and .result.agentCapabilities.loadSession == true' >/dev/null; then
                cat out err >&2; exit 1
              fi
              touch "$out"
            '';
          bundled-worktrunk-layer =pkgs.runCommand "rig-bundled-worktrunk-layer" { } ''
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

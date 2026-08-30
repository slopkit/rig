{
  description = "kit monorepo umbrella — re-exports engine, layers, and agents as flakes";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  inputs.kit.url = "path:./modules/agent";
  inputs.kit.inputs.nixpkgs.follows = "nixpkgs";

  inputs.layer-base.url = "path:./layers/base";
  inputs.layer-git.url = "path:./layers/git";
  inputs.layer-gitlab.url = "path:./layers/gitlab";
  inputs.layer-github.url = "path:./layers/github";
  inputs.layer-github-skill.url = "path:./layers/github-skill";

  inputs.agent-devops.url = "path:./agents/devops";
  inputs.agent-devops.inputs.nixpkgs.follows = "nixpkgs";
  inputs.agent-devops.inputs.kit.follows = "kit";
  inputs.agent-devops.inputs.layer-base.follows = "layer-base";
  inputs.agent-devops.inputs.layer-git.follows = "layer-git";
  inputs.agent-devops.inputs.layer-gitlab.follows = "layer-gitlab";
  inputs.agent-devops.inputs.layer-github.follows = "layer-github";

  inputs.agent-gitlab-only.url = "path:./agents/gitlab-only";
  inputs.agent-gitlab-only.inputs.nixpkgs.follows = "nixpkgs";
  inputs.agent-gitlab-only.inputs.kit.follows = "kit";
  inputs.agent-gitlab-only.inputs.layer-base.follows = "layer-base";
  inputs.agent-gitlab-only.inputs.layer-git.follows = "layer-git";
  inputs.agent-gitlab-only.inputs.layer-gitlab.follows = "layer-gitlab";

  inputs.agent-github-skill-demo.url = "path:./agents/github-skill-demo";
  inputs.agent-github-skill-demo.inputs.nixpkgs.follows = "nixpkgs";
  inputs.agent-github-skill-demo.inputs.kit.follows = "kit";
  inputs.agent-github-skill-demo.inputs.layer-github-skill.follows = "layer-github-skill";

  outputs =
    { self
    , nixpkgs
    , kit
    , layer-base
    , layer-git
    , layer-gitlab
    , layer-github
    , layer-github-skill
    , agent-devops
    , agent-gitlab-only
    , agent-github-skill-demo
    }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;

      kitLayers = {
        base = layer-base.kitLayers.base;
        git = layer-git.kitLayers.git;
        gitlab = layer-gitlab.kitLayers.gitlab;
        github = layer-github.kitLayers.github;
        "github-skill" = layer-github-skill.kitLayers."github-skill";
      };

      kitLayerMeta = {
        base = layer-base.kitLayerMeta.base;
        git = layer-git.kitLayerMeta.git;
        gitlab = layer-gitlab.kitLayerMeta.gitlab;
        github = layer-github.kitLayerMeta.github;
        "github-skill" = layer-github-skill.kitLayerMeta."github-skill";
      };

      kitAgents = {
        devops = agent-devops.kitAgent;
        gitlab-only = agent-gitlab-only.kitAgent;
        github-skill-demo = agent-github-skill-demo.kitAgent;
      };

      # Full eval catalog for kit CLI (JSON via nix eval .#kitCatalog).
      kitCatalogFor = system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          engine = kit.lib.forPkgs pkgs;
          allLayerModules = builtins.attrValues kitLayers;
          layers = engine.evalKit {
            layerModules = allLayerModules;
            mode = "layers";
          };
          evalAgent = aname: amod: engine.evalKit {
            layerModules = allLayerModules;
            agentModules = [ amod ];
            mode = "agent";
          };
          devops = evalAgent "devops" (import ./agents/devops);
          gitlabOnly = evalAgent "gitlab-only" (import ./agents/gitlab-only);
          ghSkill = evalAgent "github-skill-demo" (import ./agents/github-skill-demo);
        in
        {
          layers = layers;
          agents = {
            devops = {
              inherit (devops) name description stackDeclared stack;
            };
            gitlab-only = {
              inherit (gitlabOnly) name description stackDeclared stack;
            };
            github-skill-demo = {
              inherit (ghSkill) name description stackDeclared stack;
            };
          };
        };
    in
    {
      inherit (kit) kitModules lib;
      inherit kitLayers kitLayerMeta kitAgents;

      # Default system catalog for CLI (`nix eval .#kitCatalog --json`).
      kitCatalog = kitCatalogFor "x86_64-linux";

      packages = forAllSystems (system: {
        agents-devops = agent-devops.packages.${system}.default;
        agents-devops-opencode = agent-devops.packages.${system}.opencode;
        agents-gitlab-only = agent-gitlab-only.packages.${system}.default;
        agents-github-skill-demo = agent-github-skill-demo.packages.${system}.default;
      });

      checks = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          devops = agent-devops.packages.${system}.default;
          devopsOc = agent-devops.packages.${system}.opencode;
          gitlabOnly = agent-gitlab-only.packages.${system}.default;
          ghSkill = agent-github-skill-demo.packages.${system}.default;
        in
        {
          devops = pkgs.runCommand "check-agent-devops"
            {
              inherit devops;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              for f in AGENTS.md mcp.json sandbox.json stack.json \
                       skills/gitlab/SKILL.md skills/github/SKILL.md; do
                [ -e "$devops/$f" ] || { echo "missing $f"; exit 1; }
              done
              jq -e '.mcpServers.gitlab' "$devops/mcp.json" >/dev/null
              jq -e '.stack == ["base","git","gitlab","github"]' "$devops/stack.json" >/dev/null
              touch "$out"
            '';

          devops-opencode = pkgs.runCommand "check-agent-devops-opencode"
            { inherit devopsOc; }
            ''
              set -euo pipefail
              [ -f "$devopsOc/harness/opencode/opencode-kit-hooks.js" ]
              grep -q "tool.execute.before" "$devopsOc/harness/opencode/opencode-kit-hooks.js"
              touch "$out"
            '';

          gitlab-only = pkgs.runCommand "check-agent-gitlab-only"
            {
              inherit gitlabOnly;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.mcpServers.gitlab' "$gitlabOnly/mcp.json" >/dev/null
              touch "$out"
            '';

          github-skill-demo = pkgs.runCommand "check-github-skill-demo"
            { inherit ghSkill; }
            ''
              set -euo pipefail
              [ -e "$ghSkill/skills/find-skills/SKILL.md" ] \
                || [ -e "$ghSkill/skills/find-skills/skill-ref.json" ] \
                || { echo "missing find-skills skill"; find "$ghSkill/skills" -maxdepth 2; exit 1; }
              [ -f "$ghSkill/skills/find-skills/skill-ref.json" ]
              grep -q 'fetchFromGitHub' "$ghSkill/skills/find-skills/skill-ref.json"
              touch "$out"
            '';

          # Prove checks do not need Bun trees in the closure of agent builds.
          no-bun-in-agent = pkgs.runCommand "check-no-bun-refs"
            { inherit devops; }
            ''
              set -euo pipefail
              if grep -R "kit/src\|runtime/src\|bun.lock" "$devops" 2>/dev/null; then
                echo "agent output references Bun tree" >&2
                exit 1
              fi
              touch "$out"
            '';
        }
      );
    };
}

{
  description = "SlopKit Rig monorepo umbrella — re-exports engine, layers, and agents";

  # Only remote inputs here. Relative path: flake inputs become mutable locks when
  # Nix resolves this tree as git+file:// (see NixOS/nix#12320). Monorepo layers /
  # agents / engine are imported from the checkout instead.
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self
    , nixpkgs
    }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;

      # Engine flake outputs (self unused by engine).
      engine = (import ./modules/agent/flake.nix).outputs {
        self = ./modules/agent;
        inherit nixpkgs;
      };

      layerOut = path: (import (path + "/flake.nix")).outputs { self = path; };

      kitLayers = {
        base = (layerOut ./layers/base).kitLayers.base;
        shell = (layerOut ./layers/shell).kitLayers.shell;
        git = (layerOut ./layers/git).kitLayers.git;
        gitlab = (layerOut ./layers/gitlab).kitLayers.gitlab;
        github = (layerOut ./layers/github).kitLayers.github;
        "github-skill" = (layerOut ./layers/github-skill).kitLayers."github-skill";
        "git-ssh" = (layerOut ./layers/git-ssh).kitLayers."git-ssh";
        unslop = (layerOut ./layers/unslop).kitLayers.unslop;
        deepseek = (layerOut ./layers/deepseek).kitLayers.deepseek;
        secretGuard = (layerOut ./layers/secretGuard).kitLayers.secretGuard;
        flue = (layerOut ./layers/flue).kitLayers.flue;
        chromium = (layerOut ./layers/chromium).kitLayers.chromium;
        agent-browser = (layerOut ./layers/agent-browser).kitLayers.agent-browser;
        slack-triggers = (layerOut ./layers/slack-triggers).kitLayers.slack-triggers;
        "slack-mention-reactions" = (layerOut ./layers/slack-mention-reactions).kitLayers."slack-mention-reactions";
        slackChat = (layerOut ./layers/slackChat).kitLayers.slackChat;
        gitlab-triggers = (layerOut ./layers/gitlab-triggers).kitLayers.gitlab-triggers;
        github-triggers = (layerOut ./layers/github-triggers).kitLayers.github-triggers;
      };

      kitLayerMeta = {
        base = (layerOut ./layers/base).kitLayerMeta.base;
        shell = (layerOut ./layers/shell).kitLayerMeta.shell;
        git = (layerOut ./layers/git).kitLayerMeta.git;
        gitlab = (layerOut ./layers/gitlab).kitLayerMeta.gitlab;
        github = (layerOut ./layers/github).kitLayerMeta.github;
        "github-skill" = (layerOut ./layers/github-skill).kitLayerMeta."github-skill";
        "git-ssh" = (layerOut ./layers/git-ssh).kitLayerMeta."git-ssh";
        unslop = (layerOut ./layers/unslop).kitLayerMeta.unslop;
        deepseek = (layerOut ./layers/deepseek).kitLayerMeta.deepseek;
        secretGuard = (layerOut ./layers/secretGuard).kitLayerMeta.secretGuard;
        flue = (layerOut ./layers/flue).kitLayerMeta.flue;
        chromium = (layerOut ./layers/chromium).kitLayerMeta.chromium;
        agent-browser = (layerOut ./layers/agent-browser).kitLayerMeta.agent-browser;
        slack-triggers = (layerOut ./layers/slack-triggers).kitLayerMeta.slack-triggers;
        "slack-mention-reactions" = (layerOut ./layers/slack-mention-reactions).kitLayerMeta."slack-mention-reactions";
        slackChat = (layerOut ./layers/slackChat).kitLayerMeta.slackChat;
        gitlab-triggers = (layerOut ./layers/gitlab-triggers).kitLayerMeta.gitlab-triggers;
        github-triggers = (layerOut ./layers/github-triggers).kitLayerMeta.github-triggers;
      };

      agentOut = path: (import (path + "/flake.nix")).outputs {
        self = path;
        inherit nixpkgs;
      };

      agentDevops = agentOut ./agents/devops;
      agentGitlabOnly = agentOut ./agents/gitlab-only;
      agentGithubSkill = agentOut ./agents/github-skill-demo;
      agentDeepwriter = agentOut ./agents/deepwriter;
      agentSupport = agentOut ./agents/support;
      agentSlackAgent = agentOut ./agents/slack-agent;

      kitAgents = {
        devops = agentDevops.kitAgent;
        gitlab-only = agentGitlabOnly.kitAgent;
        github-skill-demo = agentGithubSkill.kitAgent;
        deepwriter = agentDeepwriter.kitAgent;
        support = agentSupport.kitAgent;
        slack-agent = agentSlackAgent.kitAgent;
      };

      kitCatalogFor = system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          eng = engine.lib.forPkgs pkgs;
          allLayerModules = builtins.attrValues kitLayers;
          layers = eng.evalKit {
            layerModules = allLayerModules;
            mode = "layers";
          };
          evalAgent = amod: eng.evalKit {
            layerModules = allLayerModules;
            agentModules = [ amod ];
            mode = "agent";
          };
          devops = evalAgent (import ./agents/devops);
          gitlabOnly = evalAgent (import ./agents/gitlab-only);
          ghSkill = evalAgent (import ./agents/github-skill-demo);
          deepwriterEval = evalAgent (import ./agents/deepwriter);
          supportEval = evalAgent (import ./agents/support);
          slackAgentEval = evalAgent (import ./agents/slack-agent);
        in
        {
          inherit layers;
          agents = {
            devops = {
              inherit (devops) name description avatar stackDeclared stack skills harnesses;
            };
            gitlab-only = {
              inherit (gitlabOnly) name description avatar stackDeclared stack skills harnesses;
            };
            github-skill-demo = {
              inherit (ghSkill) name description avatar stackDeclared stack skills harnesses;
            };
            deepwriter = {
              inherit (deepwriterEval) name description avatar stackDeclared stack skills harnesses;
            };
            support = {
              inherit (supportEval) name description avatar stackDeclared stack skills harnesses;
            };
            slack-agent = {
              inherit (slackAgentEval) name description avatar stackDeclared stack skills harnesses;
            };
          };
        };

      # pkgsCross: build on this host, produce a foreign closure. Do not use
      # `nix build --system` / qemu-user — that *runs* the target, it does not
      # cross-compile. Darwin is only under `cross`, never `checks`.
      crossTargets = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" "x86_64-darwin" ];
      crossPkgsFor = buildSystem: target:
        let
          pkgs = nixpkgs.legacyPackages.${buildSystem};
          names = {
            aarch64-linux = "aarch64-multiplatform";
            x86_64-linux = "gnu64";
            aarch64-darwin = "aarch64-darwin";
            x86_64-darwin = "x86_64-darwin";
          };
        in pkgs.pkgsCross.${names.${target}};

      mkRootPackages = pkgs:
        let
          eng = engine.lib.forPkgs pkgs;
          layerRootPackages = nixpkgs.lib.mapAttrs' (name: mod: {
            name = "layers-${name}-root";
            value = eng.sessionRootLayer {
              layerModules = [ mod ];
              inherit name;
            };
          }) kitLayers;
        in
        {
          agents-devops = agentDevops.lib.materialize { inherit pkgs; };
          agents-devops-opencode = agentDevops.lib.materialize { inherit pkgs; };
          agents-devops-root = agentDevops.lib.sessionRoot { inherit pkgs; };
          agents-gitlab-only = agentGitlabOnly.lib.materialize { inherit pkgs; };
          agents-gitlab-only-root = agentGitlabOnly.lib.sessionRoot { inherit pkgs; };
          agents-github-skill-demo = agentGithubSkill.lib.materialize { inherit pkgs; };
          agents-github-skill-demo-root = agentGithubSkill.lib.sessionRoot { inherit pkgs; };
          agents-deepwriter = agentDeepwriter.lib.materialize { inherit pkgs; };
          agents-deepwriter-opencode = agentDeepwriter.lib.materialize { inherit pkgs; };
          agents-deepwriter-root = agentDeepwriter.lib.sessionRoot { inherit pkgs; };
          agents-support = agentSupport.lib.materialize { inherit pkgs; };
          agents-support-opencode = agentSupport.lib.materialize { inherit pkgs; };
          agents-support-root = agentSupport.lib.sessionRoot { inherit pkgs; };
          agents-slack-agent = agentSlackAgent.lib.materialize { inherit pkgs; };
          agents-slack-agent-opencode = agentSlackAgent.lib.materialize { inherit pkgs; };
          agents-slack-agent-root = agentSlackAgent.lib.sessionRoot { inherit pkgs; };
        } // layerRootPackages;
    in
    {
      inherit (engine) kitModules lib;
      inherit kitLayers kitLayerMeta kitAgents;

      kitCatalog = kitCatalogFor "x86_64-linux";

      packages = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          publish = name: pkgs.writeShellApplication {
            name = "publish-agents-${name}";
            runtimeInputs = [ pkgs.bun pkgs.nix ];
            text = ''
              set -euo pipefail
              cd "${./.}"
              image="''${RIG_IMAGE:-''${KIT_IMAGE:-s3://''${RIG_S3_BUCKET:-''${KIT_S3_BUCKET:?set RIG_S3_BUCKET or RIG_IMAGE}}/agents/${name}@''${RIG_TAG:-''${KIT_TAG:-latest}}}}"
              exec bun run ./rig/src/index.ts publish "$image"
            '';
          };
          cross = nixpkgs.lib.genAttrs
            (builtins.filter (t: t != system) crossTargets)
            (target: mkRootPackages (crossPkgsFor system target));
        in
        mkRootPackages pkgs // {
          inherit cross;
          publish-agents-devops = publish "devops";
          publish-agents-gitlab-only = publish "gitlab-only";
          publish-agents-github-skill-demo = publish "github-skill-demo";
          publish-agents-deepwriter = publish "deepwriter";
          publish-agents-support = publish "support";
          publish-agents-slack-agent = publish "slack-agent";
        });

      checks = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          eng = engine.lib.forPkgs pkgs;
          devops = agentDevops.packages.${system}.default;
          devopsOc = agentDevops.packages.${system}.opencode;
          devopsRoot = agentDevops.packages.${system}.root;
          gitlabOnly = agentGitlabOnly.packages.${system}.default;
          gitlabOnlyRoot = agentGitlabOnly.packages.${system}.root;
          ghSkill = agentGithubSkill.packages.${system}.default;
          ghSkillRoot = agentGithubSkill.packages.${system}.root;
          deepwriter = agentDeepwriter.packages.${system}.default;
          deepwriterOc = agentDeepwriter.packages.${system}.opencode;
          deepwriterRoot = agentDeepwriter.packages.${system}.root;
          support = agentSupport.packages.${system}.default;
          supportRoot = agentSupport.packages.${system}.root;
          slackAgent = agentSlackAgent.packages.${system}.default;
          slackAgentRoot = agentSlackAgent.packages.${system}.root;
          unslopRoot = eng.sessionRootLayer {
            layerModules = [ kitLayers.unslop ];
            name = "unslop";
          };

          # Agent root for the warm Flue session service: agency stacks flue
          # the same way, so `/bin/flue-agent-server` and `/lib/node_modules`
          # must come out of the layer alone.
          flueRoot = eng.sessionRootAgent {
            layerModules = builtins.attrValues kitLayers;
            agentModule = { ... }: {
              agent.name = "flue-session-smoke";
              agent.description = "Flue session service smoke";
              agent.stack = [ "flue" ];
              agent.layers.flue.enable = true;
            };
          };

          # Thin root: /bin/bash is a store symlink. Closure is published via
          # nix copy, not copied into $out.
          checkRootEnterable = name: root: pkgs.runCommand "check-${name}-root" { inherit root; } ''
            set -euo pipefail
            [ -x "$root/bin/bash" ]
            for d in home/agent tmp run dev proc nix/store; do
              [ -d "$root/$d" ] || { echo "missing $d in $root"; exit 1; }
            done
            touch "$out"
          '';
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
              jq -e '.stack == ["base","secretGuard","git","gitlab","github"]' "$devops/stack.json" >/dev/null
              [ -f "$devops/secretGuard.json" ]
              jq -e '.enabled == true' "$devops/secretGuard.json" >/dev/null
              jq -e '.protect | index("GITLAB_TOKEN")' "$devops/secretGuard.json" >/dev/null
              jq -e '.protect | index("GITHUB_TOKEN")' "$devops/secretGuard.json" >/dev/null
              jq -e '.privileged | index("harness:opencode")' "$devops/secretGuard.json" >/dev/null
              # Node MCP servers link libssl dynamically, so exec/stdio/TLS wrap
              # covers them: they stay unprivileged.
              jq -e '.privileged | index("mcp:gitlab") | not' "$devops/secretGuard.json" >/dev/null
              jq -e '.mcpServers.gitlab.privileged == false' "$devops/mcp.json" >/dev/null
              [ -f "$devops/secrets/gitlab.secretspec.toml" ]
              grep -q GITLAB_TOKEN "$devops/secrets/gitlab.secretspec.toml"
              [ -f "$devops/secretspec.toml" ]
              grep -q '\[project\]' "$devops/secretspec.toml"
              grep -q '\[profiles.default\]' "$devops/secretspec.toml"
              jq -e '.harnesses == ["opencode","claude","flue"]' "$devops/agent.json" >/dev/null
              # devops does not stack flue — no service contract is emitted.
              [ ! -e "$devops/harness.json" ]
              [ ! -e "$devops/services.json" ]
              jq -e '.skills | index("gitlab")' "$devops/stack.json" >/dev/null
              [ -f "$devops/opencode.json" ]
              [ -f "$devops/harness/opencode/opencode-kit-hooks.js" ]
              [ -e "$devops/.config/opencode/skills/gitlab/SKILL.md" ]
              [ -e "$devops/.agents/skills/gitlab/SKILL.md" ]
              [ -e "$devops/.claude/skills/gitlab/SKILL.md" ]
              [ -f "$devops/.claude/settings.json" ]
              jq -e '.skills | index("~/skills")' "$devops/opencode.json" >/dev/null
              jq -e '.hooks.PreToolUse' "$devops/.claude/settings.json" >/dev/null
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
            {
              inherit ghSkill;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              [ -e "$ghSkill/skills/find-skills/SKILL.md" ] \
                || [ -e "$ghSkill/skills/find-skills/skill-ref.json" ] \
                || { echo "missing find-skills skill"; find "$ghSkill/skills" -maxdepth 2; exit 1; }
              [ -f "$ghSkill/skills/find-skills/skill-ref.json" ]
              grep -q 'fetchFromGitHub' "$ghSkill/skills/find-skills/skill-ref.json"
              [ -f "$ghSkill/opencode.json" ]
              [ -e "$ghSkill/.claude/skills/find-skills/skill-ref.json" ] \
                || [ -e "$ghSkill/.claude/skills/find-skills/SKILL.md" ]
              jq -e '.skills | index("~/skills")' "$ghSkill/opencode.json" >/dev/null
              touch "$out"
            '';

          unslop-layer-root-no-shell = pkgs.runCommand "check-unslop-layer-root-no-shell"
            { root = unslopRoot; }
            ''
              set -euo pipefail
              if [ -e "$root/bin/bash" ] || [ -e "$root/usr/bin/bash" ]; then
                echo "package-less layer root must not include bash" >&2
                exit 1
              fi
              touch "$out"
            '';

          deepwriter-root = pkgs.runCommand "check-deepwriter-root" {
            root = deepwriterRoot;
          } ''
            set -euo pipefail
            [ -e "$root/bin/bash" ] || [ -e "$root/usr/bin/bash" ]
            # shell layer is bash only — no CPython on the session root.
            ! [ -e "$root/bin/python3" ]
            ! [ -e "$root/usr/bin/python3" ]
            [ -e "$root/bin/git" ] || [ -e "$root/usr/bin/git" ]
            # gitMinimal: symlink target is …-git-minimal-… (not full pkgs.git / git-p4).
            readlink "$root/bin/git" | grep -q git-minimal
            [ -e "$root/bin/ssh" ] || [ -e "$root/usr/bin/ssh" ]
            [ -e "$root/bin/curl" ] || [ -e "$root/usr/bin/curl" ]
            [ -e "$root/bin/jq" ] || [ -e "$root/usr/bin/jq" ]
            [ -e "$root/bin/find" ] || [ -e "$root/usr/bin/find" ]
            [ -e "$root/bin/htop" ] || [ -e "$root/usr/bin/htop" ]
            [ -e "$root/bin/grep" ] || [ -e "$root/usr/bin/grep" ]
            [ -e "$root/bin/vi" ] || [ -e "$root/usr/bin/vi" ]
            # busybox vi only — not pkgs.vim (40+ MiB share/).
            readlink "$root/bin/vi" | grep -q busybox-vi
            [ -e "$root/bin/nano" ] || [ -e "$root/usr/bin/nano" ]
            [ -e "$root/bin/which" ] || [ -e "$root/usr/bin/which" ]
            [ -e "$root/bin/clear" ] || [ -e "$root/usr/bin/clear" ]
            [ -e "$root/etc/ssl/certs/ca-bundle.crt" ]
            [ -e "$root/etc/resolv.conf" ]
            [ -e "$root/etc/hosts" ]
            [ -e "$root/bin/opencode" ] || [ -e "$root/usr/bin/opencode" ]
            [ -e "$root/lib/libsecretGuard.so" ]
            touch "$out"
          '';

          devops-root = pkgs.runCommand "check-agent-devops-root" {
            root = devopsRoot;
          } ''
            set -euo pipefail
            [ -x "$root/bin/bash" ]
            [ -e "$root/lib/libsecretGuard.so" ]
            touch "$out"
          '';
          gitlab-only-root = checkRootEnterable "agent-gitlab-only" gitlabOnlyRoot;
          github-skill-demo-root = checkRootEnterable "agent-github-skill-demo" ghSkillRoot;

          deepwriter-opencode = pkgs.runCommand "check-deepwriter-opencode"
            {
              inherit deepwriterOc;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              [ -f "$deepwriterOc/skills/unslop/SKILL.md" ]
              [ -f "$deepwriterOc/.config/opencode/skills/unslop/SKILL.md" ]
              [ -f "$deepwriterOc/.agents/skills/unslop/SKILL.md" ]
              [ -e "$deepwriterOc/.claude/skills/unslop/SKILL.md" ]
              [ -f "$deepwriterOc/opencode.json" ]
              [ -f "$deepwriterOc/harness/opencode/opencode-kit-hooks.js" ]
              [ -f "$deepwriterOc/bin/kit-ssh-setup" ]
              [ -f "$deepwriterOc/secretspec.toml" ]
              grep -q '\[project\]' "$deepwriterOc/secretspec.toml"
              [ -f "$deepwriterOc/runtime.json" ]
              [ -L "$deepwriterOc/packages" ] || [ -d "$deepwriterOc/packages" ]
              jq -e '.provider.deepseek' "$deepwriterOc/opencode.json" >/dev/null
              jq -e '.provider.deepseek.apiType == "chat-completions"' "$deepwriterOc/opencode.json" >/dev/null
              jq -e '.model == "deepseek/deepseek-chat"' "$deepwriterOc/opencode.json" >/dev/null
              jq -e '.skills | index("~/skills")' "$deepwriterOc/opencode.json" >/dev/null
              jq -e '.stack | index("unslop")' "$deepwriterOc/stack.json" >/dev/null
              jq -e '.stack | index("shell")' "$deepwriterOc/stack.json" >/dev/null
              jq -e '.path | test("/bin$")' "$deepwriterOc/runtime.json" >/dev/null
              test -x "$(jq -r .path "$deepwriterOc/runtime.json")/bash"
              test -x "$(jq -r .path "$deepwriterOc/runtime.json")/git"
              touch "$out"
            '';

          support = pkgs.runCommand "check-agent-support"
            {
              inherit support;
              nativeBuildInputs = [ pkgs.jq pkgs.python3 ];
            }
            ''
              set -euo pipefail
              # Both triggers are present: eyes (handler) + mention (prompt).
              jq -e '.triggers | length == 2' "$support/triggers.json" >/dev/null
              eyesHandler=$(jq -r '.triggers[] | select(.name=="eyes") | .handler' "$support/triggers.json")
              mentionPrompt=$(jq -r '.triggers[] | select(.name=="mention") | .prompt' "$support/triggers.json")
              test -n "$eyesHandler"
              test -f "$support/$eyesHandler"
              test -n "$mentionPrompt"
              test -f "$support/$mentionPrompt"
              [[ "$eyesHandler" == triggers/handlers/eyes.ts ]]
              [[ "$mentionPrompt" == triggers/prompts/mention.md ]]
              grep -q '{{payload.event.channel}}' "$support/$mentionPrompt"
              jq -e '.triggers[] | select(.name=="eyes") | .session == "{{payload.team_id}}-{{payload.event.channel}}"' "$support/triggers.json" >/dev/null
              jq -e '.triggers[] | select(.name=="mention") | .session == "{{payload.team_id}}-{{payload.event.channel}}"' "$support/triggers.json" >/dev/null
              grep -q '{{payload.event.user}}' "$support/$mentionPrompt"
              grep -q '{{payload.event.text}}' "$support/$mentionPrompt"
              # Slack provider on the stack with the webhooks/slack route.
              jq -e '.providers.slack.auth.env == "SLACK_SIGNING_SECRET"' "$support/trigger-providers.json" >/dev/null
              jq -e '(.providers.slack.auth | has("value")) | not' "$support/trigger-providers.json" >/dev/null
              jq -e '.providers.slack.routes[0].path == "webhooks/slack"' "$support/trigger-providers.json" >/dev/null
              jq -e '.providers.slack.kinds.app_mention.match."payload.event.type" == "app_mention"' "$support/trigger-providers.json" >/dev/null
              # Stack includes both trigger layers (base is auto-prepended).
              jq -e '.stack | index("slack-triggers")' "$support/stack.json" >/dev/null
              jq -e '.stack | index("slack-mention-reactions")' "$support/stack.json" >/dev/null
              # Both layers' secretspec fragments are materialized; the bot
              # token lives on this behavior layer, not on slack-triggers.
              [ -f "$support/secrets/slack-triggers.secretspec.toml" ]
              [ -f "$support/secrets/slack-mention-reactions.secretspec.toml" ]
              grep -q 'SLACK_BOT_TOKEN' "$support/secrets/slack-mention-reactions.secretspec.toml"
              ! grep -q 'SLACK_BOT_TOKEN' "$support/secrets/slack-triggers.secretspec.toml"
              # No model layer and no flue: the mention prompt keeps failing with
              # the honest `no harness.json` notice.
              [ ! -e "$support/harness.json" ]
              [ ! -e "$support/services.json" ]
              [ ! -e "$support/harness/opencode/run.sh" ]
              # The supervisor resolves webhook secrets by loading this manifest
              # with the secretspec SDK, so `extends` belongs to [project].
              python3 - "$support" <<'PY'
              import sys, tomllib
              from pathlib import Path
              root = Path(sys.argv[1])
              spec = tomllib.loads((root / "secretspec.toml").read_text())
              assert sorted(spec["project"]["extends"]) == [
                  "./secrets/slack-mention-reactions.secretspec.toml",
                  "./secrets/slack-triggers.secretspec.toml",
              ], spec
              assert "profiles" in spec, spec
              PY
              touch "$out"
            '';

          support-root = checkRootEnterable "agent-support" supportRoot;

          slack-agent = pkgs.runCommand "check-agent-slack-agent"
            {
              inherit slackAgent;
              nativeBuildInputs = [ pkgs.jq pkgs.python3 ];
            }
            ''
              set -euo pipefail
              jq -e '.triggers | length == 2' "$slackAgent/triggers.json" >/dev/null
              eyesHandler=$(jq -r '.triggers[] | select(.name=="eyes") | .handler' "$slackAgent/triggers.json")
              mentionPrompt=$(jq -r '.triggers[] | select(.name=="mention") | .prompt' "$slackAgent/triggers.json")
              test -f "$slackAgent/$eyesHandler"
              test -f "$slackAgent/$mentionPrompt"
              [[ "$eyesHandler" == triggers/handlers/eyes.ts ]]
              [[ "$mentionPrompt" == triggers/prompts/mention.md ]]
              grep -q 'slack-send-message' "$slackAgent/$mentionPrompt"
              grep -q '{{payload.event.channel}}' "$slackAgent/$mentionPrompt"
              jq -e '.triggers[] | select(.name=="eyes") | .session == "{{payload.team_id}}-{{payload.event.channel}}"' "$slackAgent/triggers.json" >/dev/null
              jq -e '.triggers[] | select(.name=="mention") | .session == "{{payload.team_id}}-{{payload.event.channel}}"' "$slackAgent/triggers.json" >/dev/null
              grep -q '{{payload.event.ts}}' "$slackAgent/$mentionPrompt"
              # Reply tool is a harness tool named slack-send-message, not MCP.
              [ -f "$slackAgent/.opencode/tools/slack-send-message.ts" ]
              grep -q 'slack-send-message' "$slackAgent/.opencode/tools/slack-send-message.ts"
              grep -q 'chat.postMessage' "$slackAgent/.opencode/tools/slack-send-message.ts"
              ! grep -q 'mcp' "$slackAgent/.opencode/tools/slack-send-message.ts"
              [ -f "$slackAgent/.opencode/plugins/kit-tools.ts" ]
              grep -q '"slack-send-message"' "$slackAgent/.opencode/plugins/kit-tools.ts"
              jq -e '.mcpServers == {}' "$slackAgent/mcp.json" >/dev/null
              # A mention reaches `opencode run`: the OpenCode harness emits the
              # one-shot runner because the stack carries the deepseek model.
              jq -e '.mode == "run" and .run == ["bash","./harness/opencode/run.sh"]' \
                "$slackAgent/harness.json" >/dev/null
              test -f "$slackAgent/harness/opencode/run.sh"
              [ ! -e "$slackAgent/services.json" ]
              jq -e '.permission["*"] == "deny"' "$slackAgent/opencode.json" >/dev/null
              jq -e '.permission["slack-send-message"] == "allow"' "$slackAgent/opencode.json" >/dev/null
              jq -e '.permission.bash == "deny"' "$slackAgent/opencode.json" >/dev/null
              jq -e '.plugin | index("./.opencode/plugins/kit-tools.ts")' "$slackAgent/opencode.json" >/dev/null
              jq -e '.provider.deepseek' "$slackAgent/opencode.json" >/dev/null
              jq -e '.model == "deepseek/deepseek-chat"' "$slackAgent/opencode.json" >/dev/null
              test ! -e "${./layers/slackChat}/opencode.json"
              jq -e '.stack | index("slackChat")' "$slackAgent/stack.json" >/dev/null
              jq -e '.stack | index("secretGuard")' "$slackAgent/stack.json" >/dev/null
              jq -e '.stack | index("deepseek")' "$slackAgent/stack.json" >/dev/null
              jq -e '.stack | index("slack-triggers")' "$slackAgent/stack.json" >/dev/null
              jq -e '.stack | index("slack-mention-reactions")' "$slackAgent/stack.json" >/dev/null
              [ -f "$slackAgent/secretGuard.json" ]
              grep -q 'SLACK_BOT_TOKEN' "$slackAgent/secrets/slack-mention-reactions.secretspec.toml"
              grep -q 'DEEPSEEK_API_KEY' "$slackAgent/secrets/deepseek.secretspec.toml"
              python3 - "$slackAgent" <<'PY'
              import sys, tomllib
              from pathlib import Path
              root = Path(sys.argv[1])
              spec = tomllib.loads((root / "secretspec.toml").read_text())
              assert "./secrets/slack-triggers.secretspec.toml" in spec["project"]["extends"]
              assert "./secrets/slack-mention-reactions.secretspec.toml" in spec["project"]["extends"]
              assert "./secrets/deepseek.secretspec.toml" in spec["project"]["extends"]
              PY
              touch "$out"
            '';

          slack-agent-root = checkRootEnterable "agent-slack-agent" slackAgentRoot;

          harness-modules = pkgs.runCommand "check-harness-modules"
            {
              inherit devops deepwriter ghSkill;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              # Default packages include every supported harness (not an opencode-only attr).
              # No model layer in these stacks: no runner, no service contract.
              for agent in "$devops" "$ghSkill"; do
                jq -e '.harnesses == ["opencode","claude","flue"]' "$agent/agent.json" >/dev/null
                [ -f "$agent/opencode.json" ]
                [ -f "$agent/harness/opencode/opencode-kit-hooks.js" ]
                [ -f "$agent/.claude/settings.json" ]
                # None of these stack flue or a model: both harnesses stay inert.
                [ ! -e "$agent/harness.json" ]
                [ ! -e "$agent/services.json" ]
                [ ! -e "$agent/harness/opencode/run.sh" ]
                [ ! -e "$agent/.flue" ]
                [ -L "$agent/.config/opencode/skills" ] || [ -d "$agent/.config/opencode/skills" ]
                [ -L "$agent/.agents/skills" ] || [ -d "$agent/.agents/skills" ]
                [ -L "$agent/.claude/skills" ] || [ -d "$agent/.claude/skills" ]
              done
              # A model layer brings the one-shot OpenCode runner.
              jq -e '.harnesses == ["opencode","claude","flue"]' "$deepwriter/agent.json" >/dev/null
              jq -e '.mode == "run" and .run == ["bash","./harness/opencode/run.sh"]' \
                "$deepwriter/harness.json" >/dev/null
              [ -f "$deepwriter/harness/opencode/run.sh" ]
              grep -q 'opencode run' "$deepwriter/harness/opencode/run.sh"
              [ ! -e "$deepwriter/services.json" ]
              # Models → OpenCode provider (no layer-owned opencode.json).
              jq -e '.provider.deepseek.options.apiKey == "{env:DEEPSEEK_API_KEY}"' "$deepwriter/opencode.json" >/dev/null
              test ! -e "${./layers/deepseek}/opencode.json"
              touch "$out"
            '';

          agent-browser-layer = pkgs.runCommand "check-agent-browser-layer"
            {
              agent = eng.materializeAgent {
                layerModules = [ kitLayers.chromium kitLayers.agent-browser ];
                agentModule = { ... }: {
                  agent.name = "agent-browser-smoke";
                  agent.description = "agent-browser layer smoke";
                  agent.stack = [ "agent-browser" ];
                  agent.layers.chromium.enable = true;
                  agent.layers.agent-browser.enable = true;
                };
              };
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              test ! -e "$agent/skills/agent-browser/SKILL.md"
              for skill in core dogfood; do
                [ -f "$agent/skills/$skill/SKILL.md" ]
                ! grep -q 'discovery stub' "$agent/skills/$skill/SKILL.md"
                grep -q 'agent-browser' "$agent/skills/$skill/SKILL.md"
              done
              grep -q 'AGENT_BROWSER_ALLOWED_DOMAINS' \
                "$agent/secrets/agent-browser.secretspec.toml"
              test -x "$(jq -r .path "$agent/runtime.json")/agent-browser"
              test -x "$(jq -r .path "$agent/runtime.json")/chromium"
              touch "$out"
            '';

          flue-harness = pkgs.runCommand "check-flue-harness"
            {
              flueAgent = eng.materializeAgent {
                layerModules = [ kitLayers.flue ];
                agentModule = { ... }: {
                  agent.name = "agency-developer";
                  agent.description = "Flue harness smoke";
                  agent.stack = [ "flue" ];
                  agent.layers.flue.enable = true;
                };
              };
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.mode == "service" and .privileged == false' "$flueAgent/harness.json" >/dev/null
              jq -e '.services.flue.command == ["flue-agent-server"]' "$flueAgent/services.json" >/dev/null
              jq -e '.services.flue.privileged == false' "$flueAgent/services.json" >/dev/null
              jq -e '.services.flue.env == {
                "CI_PROJECT_DIR":"/home/agent/workdir",
                "FLUE_AGENT_MODULE":"/lib/node_modules/@slopkit/agency/src/agents/developer.ts",
                "FLUE_DB_MODULE":"/lib/node_modules/@slopkit/agency/db.ts",
                "FLUE_LISTEN":"127.0.0.1:3583"
              }' "$flueAgent/services.json" >/dev/null
              jq -e '.services.flue.ready == {"tcp":"127.0.0.1:3583","timeoutMs":60000}' "$flueAgent/services.json" >/dev/null
              jq -e '.services.flue.work == {"kind":"http","url":"http://127.0.0.1:3583/v1/prompt"}' "$flueAgent/services.json" >/dev/null
              [ -L "$flueAgent/.flue/skills" ] || [ -d "$flueAgent/.flue/skills" ]
              touch "$out"
            '';

          # Harness write order is load-bearing: opencode emits the run-mode
          # runner, flue is applied last and overwrites harness.json, so a stack
          # with both flue and a model stays service mode.
          flue-model-harness-order = pkgs.runCommand "check-flue-model-harness-order"
            {
              agent = eng.materializeAgent {
                layerModules = [ kitLayers.flue kitLayers.deepseek ];
                agentModule = { ... }: {
                  agent.name = "flue-deepseek-smoke";
                  agent.description = "Flue + model harness write order";
                  agent.stack = [ "flue" "deepseek" ];
                  agent.layers.flue.enable = true;
                  agent.layers.deepseek.enable = true;
                };
              };
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.mode == "service"' "$agent/harness.json" >/dev/null
              [ -f "$agent/services.json" ]
              # The opencode module still materializes its helper; only the
              # harness.json service contract wins.
              [ -f "$agent/harness/opencode/run.sh" ]
              touch "$out"
            '';

          # The materialized helper against a stub opencode CLI: argv mapping,
          # exit-code passthrough, and conversation → session continuity.
          opencode-run-helper = pkgs.runCommand "check-opencode-run-helper"
            {
              helper = ./modules/harness/opencode-run.sh;
              nativeBuildInputs = [ pkgs.bash pkgs.coreutils pkgs.gnugrep pkgs.jq ];
            }
            ''
              set -euo pipefail
              work="''${TMPDIR:-$(pwd)}/helper"
              stubdir="$work/stub"
              mkdir -p "$stubdir"
              export STUB_STORE="$work/store"
              export XDG_STATE_HOME="$work/state"
              : > "$STUB_STORE"

              cat > "$stubdir/opencode" <<'STUB'
              #!${pkgs.bash}/bin/bash
              # Stub of the pinned opencode surfaces the helper relies on:
              # `run` (with --auto/--session/--) and `session list --format json`
              # (newest first). Unknown --session ids are rejected like the real CLI.
              set -uo pipefail
              printf '%s\n' "$*" >> "$STUB_ARGV_LOG"
              store="$STUB_STORE"
              [ -f "$store" ] || : > "$store"
              case "''${1:-}" in
                session)
                  max=0
                  shift
                  while [ $# -gt 0 ]; do
                    case "$1" in
                      --max-count) max="$2"; shift 2 ;;
                      *) shift ;;
                    esac
                  done
                  if [ "$max" -gt 0 ]; then
                    ids="$(head -n "$max" "$store")"
                  else
                    ids="$(cat "$store")"
                  fi
                  printf '[\n'
                  first=1
                  while IFS= read -r id; do
                    [ -n "$id" ] || continue
                    if [ "$first" = 1 ]; then first=0; else printf ',\n'; fi
                    printf '  {"id": "%s", "title": "stub"}' "$id"
                  done <<< "$ids"
                  printf '\n]\n'
                  exit 0
                  ;;
                run)
                  shift
                  session=""
                  while [ $# -gt 0 ]; do
                    case "$1" in
                      --session) session="$2"; shift 2 ;;
                      --auto) shift ;;
                      --) shift; break ;;
                      *) shift ;;
                    esac
                  done
                  if [ -n "$session" ]; then
                    grep -qx -- "$session" "$store" || {
                      echo "Error: Session not found" >&2
                      exit 1
                    }
                    echo "stub: continued $session"
                    exit "''${STUB_RUN_EXIT:-0}"
                  fi
                  next="ses_stub$(( $(wc -l < "$store") + 1 ))"
                  printf '%s\n' "$next" | cat - "$store" > "$store.next"
                  mv "$store.next" "$store"
                  echo "$next"
                  exit "''${STUB_RUN_EXIT:-0}"
                  ;;
              esac
              echo "stub opencode: unsupported: $*" >&2
              exit 64
              STUB
              chmod +x "$stubdir/opencode"
              export PATH="$stubdir:$PATH"

              # 1. First run for a conversation: no --session, --data dropped,
              #    the created session id is stored.
              STUB_ARGV_LOG="$work/argv1" bash "$helper" \
                --id conv-a --message "hello one" --data '{"channel":"C1"}' \
                > "$work/out1" 2>&1
              [ "$(cat "$work/out1")" = "ses_stub1" ]
              grep -q -- 'run --auto -- hello one' "$work/argv1"
              if grep -q -- '--session' "$work/argv1"; then
                echo "first run must not pass --session" >&2; exit 1
              fi
              if grep -q -- '--data' "$work/argv1"; then
                echo "--data must be dropped" >&2; exit 1
              fi
              [ "$(cat "$XDG_STATE_HOME/opencode-run/conv-a")" = "ses_stub1" ]

              # 2. Same conversation again: the stored id is continued, nothing new.
              STUB_ARGV_LOG="$work/argv2" bash "$helper" \
                --id conv-a --message "hello two" > "$work/out2" 2>&1
              grep -q -- '--session ses_stub1' "$work/argv2"
              [ "$(cat "$work/out2")" = "stub: continued ses_stub1" ]
              [ "$(wc -l < "$STUB_STORE" | tr -d ' ')" = 1 ]
              [ "$(cat "$XDG_STATE_HOME/opencode-run/conv-a")" = "ses_stub1" ]

              # 3. A stored id the CLI no longer knows falls back to a fresh run
              #    and rewrites the mapping.
              printf 'ses_stale\n' > "$XDG_STATE_HOME/opencode-run/conv-b"
              STUB_ARGV_LOG="$work/argv3" bash "$helper" \
                --id conv-b --message "hello three" > "$work/out3" 2>&1
              if grep -q -- '--session' "$work/argv3"; then
                echo "stale id must not be passed to --session" >&2; exit 1
              fi
              [ "$(cat "$XDG_STATE_HOME/opencode-run/conv-b")" = "ses_stub2" ]

              # 4. No --id: nothing is stored.
              STUB_ARGV_LOG="$work/argv4" XDG_STATE_HOME="$work/state4" \
                bash "$helper" --message "no id" > "$work/out4" 2>&1
              [ ! -e "$work/state4/opencode-run" ]

              # 5. Exit status and a leading-dash prompt survive.
              STUB_ARGV_LOG="$work/argv5" STUB_RUN_EXIT=3 XDG_STATE_HOME="$work/state5" \
                bash "$helper" --id conv-c --message "-dash prompt" > "$work/out5" 2>&1 || code=$?
              [ "''${code:-0}" = 3 ]
              grep -q -- '-- -dash prompt' "$work/argv5"
              [ "$(cat "$work/state5/opencode-run/conv-c")" = "ses_stub4" ]

              # 6. Missing --message is a usage error, not a run.
              if STUB_ARGV_LOG="$work/argv6" bash "$helper" --id conv-d > /dev/null 2>&1; then
                echo "missing --message must fail" >&2; exit 1
              fi

              # 7. An id that cannot be a file name gets no continuity.
              STUB_ARGV_LOG="$work/argv7" XDG_STATE_HOME="$work/state7" bash "$helper" \
                --id 'slack:C1/169.42' --message "weird id" > "$work/out7" 2>&1
              if grep -q -- '--session' "$work/argv7"; then
                echo "unusable conversation id must not continue a session" >&2; exit 1
              fi
              [ ! -e "$work/state7/opencode-run" ]
              touch "$out"
            '';

          flue-session-root = pkgs.runCommand "check-flue-session-root"
            { root = flueRoot; }
            ''
              set -euo pipefail
              [ -x "$root/bin/flue-agent-server" ]
              [ -x "$root/bin/node" ]
              [ -f "$root/lib/flue-agent-server/server.mjs" ]
              # Agent packages resolve `@flue/*` through /lib/node_modules.
              [ -d "$root/lib/node_modules/@flue/runtime" ]
              [ -d "$root/lib/node_modules/@flue/postgres" ]
              touch "$out"
            '';

          flue-agent-server = pkgs.runCommand "check-flue-agent-server"
            {
              root = flueRoot;
              tests = ./layers/flue/server/test;
            }
            ''
              set -euo pipefail
              export HOME="$TMPDIR"
              export FLUE_AGENT_SERVER_BIN="$root/bin/flue-agent-server"
              export FLUE_AGENT_SERVER_SRC="$root/lib/flue-agent-server"
              export FLUE_AGENT_SERVER_MODULES="$root/lib/node_modules"
              "$root/bin/node" --test "$tests"/*.test.mjs
              touch "$out"
            '';

          no-bun-in-agent = pkgs.runCommand "check-no-bun-refs"
            { inherit devops; }
            ''
              set -euo pipefail
              if grep -R "rig/src\|runtime/src\|bun.lock" "$devops" 2>/dev/null; then
                echo "agent output references Bun tree" >&2
                exit 1
              fi
              touch "$out"
            '';
        }
        // engine.checks.${system}
      );
    };
}

{
  description = "rig composition engine";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      mkLib =
        pkgs:
        import ./lib.nix {
          lib = pkgs.lib;
          inherit pkgs;
        };
    in
    {
      modules.options = import ./options.nix;
      layers = { };
      lib = {
        eval = { pkgs, ... }@args: (mkLib pkgs).eval (builtins.removeAttrs args [ "pkgs" ]);
        materializeAgent =
          { pkgs, ... }@args: (mkLib pkgs).materializeAgent (builtins.removeAttrs args [ "pkgs" ]);
        forPkgs = pkgs: mkLib pkgs;
        workspace = import ./workspace.nix {
          lib = nixpkgs.lib;
          pkgs = nixpkgs.legacyPackages.x86_64-linux;
        };
      };
      legacyPackages = forAllSystems (system: mkLib nixpkgs.legacyPackages.${system});
      checks = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          lib = pkgs.lib;
          engine = mkLib pkgs;
          fixture = import ./tests/workspace { inherit lib; };
          testRig.layers.base = fixture.base;
          workspace =
            (import ./workspace.nix {
              inherit lib pkgs;
            })
              {
                self = ./tests/workspace;
                rig = testRig;
                inherit nixpkgs;
              };
          remoteWorkspace =
            (import ./workspace.nix {
              inherit lib pkgs;
            })
              {
                self = ./tests/workspace;
                rig = testRig;
                inherit nixpkgs;
                remote = {
                  layer = fixture.notes;
                };
              };
          # Published skill-only flake added the way `rig add` records an input.
          skillWorkspace =
            (import ./workspace.nix {
              inherit lib pkgs;
            })
              {
                self = ./tests/skill-workspace;
                rig = testRig;
                inherit nixpkgs;
                added = {
                  outPath = ./tests/added-layer;
                  layer = import ./tests/added-layer/default.nix;
                };
              };
          # A workspace that takes `base` from another workspace, as every
          # repository beside rig does.
          consumerWorkspace =
            (import ./workspace.nix {
              inherit lib pkgs;
            })
              {
                self = ./tests/skill-workspace;
                rig = workspace;
                inherit nixpkgs;
                added = {
                  outPath = ./tests/added-layer;
                  layer = import ./tests/added-layer/default.nix;
                };
              };
          empty = engine.eval {
            layerModules = {
              base = fixture.base;
            };
            mode = "layers";
          };
          local = engine.eval {
            layerModules = {
              base = fixture.base;
              notes = fixture.notes;
            };
            agentModules = [ fixture.agent ];
            mode = "agent";
          };
          nested = engine.eval {
            layerModules = {
              base = fixture.base;
              git = fixture.git;
              gitlab = fixture.gitlab;
            };
            agentModules = [ fixture.nestedAgent ];
            mode = "agent";
          };
          opencodeLayer = import ../../layers/opencode/default.nix;
          deepseekLayer = import ../../layers/deepseek/default.nix;
          cineticLayer = import ../../layers/cinetic/default.nix;
          cineticLayerModules = {
            base = fixture.base;
            node = nodeLayerModule;
            cinetic = cineticLayer;
          };
          cineticAgentModule = { layers, ... }: {
            agent.name = "cinetic-smoke";
            agent.compose = [ layers.cinetic ];
          };
          cineticMat = engine.materializeAgent {
            layerModules = cineticLayerModules;
            agentModule = cineticAgentModule;
          };
          cineticRoot = engine.sessionRootLayer {
            layerModules = cineticLayerModules;
            name = "cinetic";
          };
          cineticAgentRoot = engine.sessionRootAgent {
            layerModules = cineticLayerModules;
            agentModule = cineticAgentModule;
          };
          cineticDefaults =
            (engine.eval {
              layerModules = cineticLayerModules;
              name = "cinetic";
              mode = "layer";
            }).secrets;
          flueLayerPkgs = (import ../../layers/flue/default.nix { inherit lib pkgs; }).packages;
          flueServer = builtins.head (
            builtins.filter (p: (p.pname or "") == "flue-agent-server") flueLayerPkgs
          );
          behaviorLayer = {
            hooks = [
              {
                id = "tool.before";
                command = "echo before";
              }
              {
                id = "tool.after";
                command = "printf '%s' \"$KIT_HOOK_META\" | jq -r '\"after \" + .output.status' >> \"$HOOK_LOG\"";
              }
              {
                id = "prompt.submit";
                command = "echo prompt >> \"$HOOK_LOG\"";
              }
              {
                id = "permission.ask";
                command = "echo no >&2; exit 1";
              }
              {
                id = "session.start";
                command = "echo start >> \"$HOOK_LOG\"";
              }
              {
                id = "session.idle";
                command = "echo idle >> \"$HOOK_LOG\"";
              }
              {
                id = "session.end";
                command = "echo end >> \"$HOOK_LOG\"";
              }
            ];
            tools.echo = {
              description = "Echo input";
              source = builtins.toFile "echo.ts" "export default {};\n";
            };
            disableNativeTools = true;
          };
          copyLayer = {
            materializeGenerator = _: {
              copies."vendor/copied" = pkgs.writeTextDir "marker.txt" "copied\n";
            };
          };
          copyMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              copy = copyLayer;
            };
            agentModule = { layers, ... }: {
              agent.name = "copy-smoke";
              agent.compose = [ layers.copy ];
            };
          };
          libMarker = pkgs.runCommand "init-lib-marker" { } ''
            mkdir -p "$out/lib"
            printf 'present\n' > "$out/lib/init-marker"
          '';
          initLayer = {
            packages = [
              pkgs.netcat
              libMarker
            ];
            materializeGenerator = _: {
              initCapture = [ "init.marker" ];
            };
            services.marker = {
              command = [
                "sh"
                "-c"
                "test -f /lib/init-marker && printf 'ok\\n' > \"$HOME/init.marker\" && exec nc -l 127.0.0.1 18421"
              ];
              ready = {
                tcp = "127.0.0.1:18421";
                timeoutMs = 10000;
              };
            };
          };
          initMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              init = initLayer;
            };
            agentModule = { layers, ... }: {
              agent.name = "init-smoke";
              agent.compose = [ layers.init ];
            };
          };
          opencodeMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              behavior = behaviorLayer;
              opencode = opencodeLayer;
              deepseek = deepseekLayer;
            };
            agentModule = { layers, ... }: {
              agent.name = "opencode-smoke";
              agent.compose = [
                layers.behavior
                layers.opencode
                layers.deepseek
              ];
            };
          };
          # Model settings a layer sets and the agent overrides, on a provider
          # with a configurable cache next to one without.
          opencodeModelsMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              opencode = opencodeLayer;
              deepseek = deepseekLayer;
              anthropic = import ../../layers/anthropic/default.nix;
              tuned.models = {
                effort = "high";
                cacheLifetime = "5m";
              };
            };
            agentModule = { layers, ... }: {
              agent = {
                name = "opencode-models-smoke";
                compose = [
                  layers.opencode
                  layers.anthropic
                  layers.deepseek
                  layers.tuned
                ];
                models = {
                  default = "anthropic/claude-sonnet-5-5";
                  effort = "low";
                };
                conversation = {
                  autoCompact = false;
                  generateTitle = false;
                };
              };
            };
          };
          worktrunkMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              git = fixture.git;
              worktrunk = import ../../layers/worktrunk/default.nix;
              opencode = opencodeLayer;
            };
            agentModule = { layers, ... }: {
              agent.name = "worktrunk-smoke";
              agent.compose = [
                layers.worktrunk
                layers.opencode
              ];
            };
          };
          nodeLayerModule = import ../../layers/node/default.nix;
          nodeLayer = nodeLayerModule { inherit lib pkgs; };
          last30daysMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              python = import ../../layers/python/default.nix;
              last30days = import ../../layers/last30days/default.nix;
            };
            agentModule = { layers, ... }: {
              agent.name = "last30days-smoke";
              agent.compose = [ layers.last30days ];
            };
          };
          # The shipped marketing-skills demo, built from its own declaration.
          # The agent names only marketing-skills, so this also proves the
          # layer's compose edge to node.
          marketingSkillsMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              node = nodeLayerModule;
              "marketing-skills" = import ../../layers/marketing-skills/default.nix;
              opencode = opencodeLayer;
              openrouter = import ../../layers/openrouter/default.nix;
            };
            agentModule = import ../../agents/marketing-skills-demo/default.nix;
          };
          # The layer alone on node, to prove it adds no egress of its own.
          marketingSkillsOnlyMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              node = nodeLayerModule;
              "marketing-skills" = import ../../layers/marketing-skills/default.nix;
            };
            agentModule = { layers, ... }: {
              agent.name = "marketing-skills-smoke";
              agent.compose = [ layers."marketing-skills" ];
            };
          };
          # The shipped ponytail demo, built by the engine from its own layers.
          ponytailMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              git = import ../../layers/git/default.nix;
              ponytail = import ../../layers/ponytail/default.nix;
              opencode = opencodeLayer;
              openrouter = import ../../layers/openrouter/default.nix;
              python = import ../../layers/python/default.nix;
            };
            agentModule = import ../../agents/ponytail-demo/default.nix;
          };
          # The shipped diagram-design demo, built by the engine from its own layers.
          diagramDesignMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              "diagram-design" = import ../../layers/diagram-design/default.nix;
              opencode = opencodeLayer;
              openrouter = import ../../layers/openrouter/default.nix;
            };
            agentModule = import ../../agents/diagram-design-demo/default.nix;
          };
          # The rea layer alone, and the shipped rea demo with its fixture.
          reaMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              rea = import ../../layers/rea/default.nix;
            };
            agentModule = { layers, ... }: {
              agent.name = "rea-smoke";
              agent.compose = [ layers.rea ];
            };
          };
          reaDemoMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              rea = import ../../layers/rea/default.nix;
              "rea-demo-fixture" = import ../../layers/rea-demo-fixture/default.nix;
              opencode = opencodeLayer;
              openrouter = import ../../layers/openrouter/default.nix;
            };
            agentModule = import ../../agents/rea-demo/default.nix;
          };
          # The shipped archify demo, built by the engine from its own layers.
          archifyMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              git = import ../../layers/git/default.nix;
              node = nodeLayerModule;
              archify = import ../../layers/archify/default.nix;
              opencode = opencodeLayer;
              openrouter = import ../../layers/openrouter/default.nix;
            };
            agentModule = import ../../agents/archify-demo/default.nix;
          };
          servicesMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              early.services = {
                first = {
                  command = [ "first" ];
                  work.kind = "acp";
                };
                duplicate = {
                  command = [ "early" ];
                  env.KEEP = "yes";
                };
              };
              later.services = {
                duplicate = {
                  command = [ "later" ];
                  env.FLUE_AGENT_MODULE = "/lib/demo.ts";
                };
                work = {
                  command = [ "work" ];
                  work = {
                    kind = "http";
                    url = "http://127.0.0.1:3000";
                  };
                };
              };
            };
            agentModule = { layers, ... }: {
              agent.name = "services-smoke";
              agent.compose = [
                layers.early
                layers.later
              ];
              agent.services.duplicate.env.FLUE_LISTEN = "127.0.0.1:9";
            };
          };
          # Two layers declare a terminal; the later one wins. A third
          # agent composes neither and gets no `tty` in runtime.json.
          ttyLayers = {
            base = fixture.base;
            early.tty = {
              command = [ "early-tui" ];
            };
            later.tty = {
              command = [
                "bash"
                "./later-tui.sh"
              ];
              service = "work";
              env.TUI_MODE = "full";
            };
            early.home.runtimeAccess = true;
            later.home = {
              workspace = true;
              service = {
                command = [ "serve" ];
                stopUnusedAfterMs = 60000;
              };
              artifacts.tool = {
                archive = "https://x.invalid/{version}/tool-{platform}.tar.gz";
                checksums = "https://x.invalid/{version}/SUMS";
                platforms.x86_64-linux = "x64";
                executable = "tool";
              };
            };
          };
          ttyMat = engine.materializeAgent {
            skipInit = true;
            layerModules = ttyLayers;
            agentModule = { layers, ... }: {
              agent.name = "tty-smoke";
              agent.compose = [
                layers.early
                layers.later
              ];
            };
          };
          ttyNoneMat = engine.materializeAgent {
            skipInit = true;
            layerModules = ttyLayers;
            agentModule = { ... }: {
              agent.name = "tty-none";
              agent.compose = [ ];
            };
          };
          flueEnvMat = engine.materializeAgent {
            skipInit = true;
            layerModules = {
              base = fixture.base;
              flue.contextEnv = {
                CI_PROJECT_ID = "projectId";
              };
              # The composed default model reaches Flue as `harness.json.model`
              # (the flue layer maps `models.default`; the server exposes it as
              # `FLUE_MODEL`).
              flue.models.default = "deepseek/deepseek-chat";
              # Composed providers reach the service as `harness.json.providers`.
              flue.models.providers.deepseek = {
                name = "DeepSeek";
                kind = "openai-compatible";
                baseURL = "https://api.deepseek.com/v1";
                apiKeyEnv = "DEEPSEEK_API_KEY";
                models.deepseek-chat = {
                  name = "DeepSeek Chat";
                  contextWindow = 128000;
                  cost = {
                    input = 0.15;
                    output = 0.6;
                    cacheRead = 0.003;
                    peak = {
                      hours = [
                        "01:00-04:00"
                        "06:00-10:00"
                      ];
                      input = 0.3;
                      output = 1.2;
                    };
                  };
                };
                # No window of its own: model-windows.json supplies it.
                models.deepseek-v4-flash = {
                  name = "DeepSeek V4 Flash";
                };
                # Neither declared nor in the table: stays unknown.
                models.deepseek-unlisted = {
                  name = "Unlisted";
                };
              };
              flue.services.flue = {
                command = [ "flue-agent-server" ];
                env = {
                  FLUE_LISTEN = "127.0.0.1:3583";
                  CI_PROJECT_DIR = "/home/agent/workdir";
                };
                ready = {
                  tcp = "127.0.0.1:3583";
                  timeoutMs = 60000;
                };
                work = {
                  kind = "http";
                  url = "http://127.0.0.1:3583/v1/prompt";
                  replay = true;
                };
              };
            };
            agentModule = { layers, ... }: {
              agent.name = "flue-env-smoke";
              agent.compose = [ layers.flue ];
              agent.services.flue.env.FLUE_AGENT_MODULE = "/lib/agents/demo.ts";
            };
          };
          # Portable hooks on a flue composition: supported ids reach
          # harness.json, unsupported ids (permission.ask, tool.before) are
          # skipped without failing the build.
          flueHooksMat = engine.materializeAgent {
            skipInit = true;
            layerModules = {
              base = fixture.base;
              behavior.hooks = [
                {
                  id = "tool.after";
                  command = "echo after";
                }
                {
                  id = "session.start";
                  command = "echo start";
                }
                {
                  id = "permission.ask";
                  command = "echo denied";
                }
                {
                  id = "tool.before";
                  command = "echo before";
                }
              ];
              flue = { };
            };
            agentModule = { layers, ... }: {
              agent.name = "flue-hooks-smoke";
              agent.compose = [
                layers.behavior
                layers.flue
              ];
            };
          };
          triggerLayer = {
            secrets.SIGNING_SECRET = {
              description = "Webhook signing secret";
              required = true;
              secret = true;
            };
            triggerProvider = {
              id = "smoke";
              auth = {
                env = "SIGNING_SECRET";
                hmac = {
                  header = "x-smoke-signature";
                  message = "{{headers.x-smoke-time}}.{{body}}";
                  timestamp.header = "x-smoke-time";
                };
              };
              routes = [ { path = "webhooks/smoke"; } ];
              kinds.mention.match.payload.type = "mention";
            };
            triggers.eyes = {
              provider = "smoke";
              kind = "mention";
              handler = builtins.toFile "eyes.ts" "export {};\n";
            };
          };
          triggerAgent = { layers, ... }: {
            agent.name = "trigger-smoke";
            agent.compose = [ layers.trigger ];
            agent.triggers.mention = {
              provider = "smoke";
              kind = "mention";
              prompt = builtins.toFile "mention.md" "hello {{payload.text}}\n";
            };
          };
          triggerMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              trigger = triggerLayer;
            };
            agentModule = triggerAgent;
          };
          triggerEval = engine.eval {
            layerModules = {
              base = fixture.base;
              trigger = triggerLayer;
            };
            agentModules = [ triggerAgent ];
            mode = "agent";
          };
          unknownTrigger = builtins.tryEval (
            builtins.deepSeq
              (engine.eval {
                layerModules = {
                  base = fixture.base;
                  trigger = triggerLayer;
                };
                agentModules = [
                  ({ layers, ... }: {
                    agent.name = "bad-trigger";
                    agent.compose = [ layers.trigger ];
                    agent.triggers.bad = {
                      provider = "smoke";
                      kind = "missing";
                      prompt = builtins.toFile "bad.md" "bad\n";
                    };
                  })
                ];
                mode = "agent";
              }).triggers
              true
          );
          # A timestamp the signature does not cover would let anyone redate a
          # captured request.
          unsignedTimestamp = builtins.tryEval (
            builtins.deepSeq
              (engine.eval {
                layerModules = {
                  base = fixture.base;
                  trigger = lib.recursiveUpdate triggerLayer {
                    triggerProvider.auth.hmac.message = "{{body}}";
                  };
                };
                agentModules = [ triggerAgent ];
                mode = "agent";
              }).triggerProviders
              true
          );
          chatModulesMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              cards.chatModules = [
                (builtins.toFile "cards.tsx" ''
                  import { Card, createElement, registerTool, type ToolSingleProps } from "@slopkit/chat/cards";
                  const Deploy = ({ tool }: ToolSingleProps) => <Card tool={tool}><>{"</script>"}</></Card>;
                  registerTool("acme_deploy", { single: Deploy });
                '')
              ];
            };
            agentModule =
              { layers, ... }:
              {
                agent.name = "chat-modules-smoke";
                agent.compose = [
                  layers.base
                  layers.cards
                ];
              };
          };
          secretGuardMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              "secret-guard" = import ../../layers/secret-guard/default.nix;
              protected = {
                secrets.API_TOKEN = {
                  description = "API token";
                  required = true;
                  secret = true;
                };
                secrets.CODEX_AUTH = {
                  description = "Codex auth.json";
                  file = ".codex/auth.json";
                  mode = "0640";
                };
                services.opencode.command = [ "opencode" ];
              };
            };
            agentModule = { layers, ... }: {
              agent.name = "secret-guard-smoke";
              agent.compose = [
                layers."secret-guard"
                layers.protected
              ];
            };
          };
          rootAgent = engine.sessionRootAgent {
            layerModules = {
              base = fixture.base;
            };
            agentModule = { ... }: {
              agent.name = "root-smoke";
              agent.compose = [ ];
            };
          };
          differingFiles = builtins.tryEval (
            (engine.materializeAgent {
              layerModules = {
                base = fixture.base;
                a.files."collision.txt".source = builtins.toFile "a.txt" "a\n";
                b.files."collision.txt".source = builtins.toFile "b.txt" "b\n";
              };
              agentModule = { layers, ... }: {
                agent.name = "file-conflict";
                agent.compose = [
                  layers.a
                  layers.b
                ];
              };
            }).drvPath
          );
          identicalFilesMat = engine.materializeAgent {
            layerModules = {
              base = fixture.base;
              a.files."same.txt".source = builtins.toFile "same-a.txt" "same\n";
              b.files."same.txt".source = builtins.toFile "same-b.txt" "same\n";
            };
            agentModule = { layers, ... }: {
              agent.name = "identical-files";
              agent.compose = [
                layers.a
                layers.b
              ];
            };
          };
          cycle = builtins.tryEval (
            (engine.eval {
              layerModules = {
                base = fixture.base;
                a = fixture.a;
                b = fixture.b;
              };
              agentModules = [ fixture.cycleAgent ];
              mode = "agent";
            }).compose
          );
          missing = builtins.tryEval (
            (engine.eval {
              layerModules = {
                base = fixture.base;
              };
              agentModules = [ fixture.missingAgent ];
              mode = "agent";
            }).compose
          );
          invalid = builtins.tryEval (
            builtins.deepSeq
              ((import ./workspace.nix { inherit lib pkgs; }) {
                self = ./tests/workspace;
                rig = testRig;
                inherit nixpkgs;
                invalid = {
                  layer = 1;
                };
              }).layers
              true
          );
          duplicate = builtins.tryEval (
            builtins.deepSeq
              ((import ./workspace.nix { inherit lib pkgs; }) {
                self = ./tests/workspace;
                rig = testRig;
                inherit nixpkgs;
                notes = {
                  layer = fixture.notes;
                };
              }).layers
              true
          );
          reservedBase = builtins.tryEval (
            builtins.deepSeq
              ((import ./workspace.nix { inherit lib pkgs; }) {
                self = ./tests/workspace;
                rig = testRig;
                inherit nixpkgs;
                base = {
                  layer = fixture.notes;
                };
              }).layers
              true
          );
          ignoredInput = builtins.tryEval (
            builtins.deepSeq
              ((import ./workspace.nix { inherit lib pkgs; }) {
                self = ./tests/workspace;
                rig = testRig;
                inherit nixpkgs;
                accidental = {
                  packages.${system}.default = pkgs.hello;
                };
              }).layers
              true
          );
        in
        {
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
            test "${builtins.concatStringsSep "," workspace.rig.catalog.agents.notes.compose}" = "base,notes"
            test "${workspace.rig.catalog.layers.notes.name}" = notes
            test "${workspace.rig.layers.notes.description}" = notes
            test "${remoteWorkspace.layers.remote.description}" = notes
            # `rig publish` hashes this directory, so it must be one that exists.
            test "${consumerWorkspace.rig.catalog.layers.base.dir}" = "${toString ./tests/workspace/layers/base}"
            touch "$out"
          '';
          skills-only-added-layer =
            pkgs.runCommand "rig-skills-only-added-layer"
              { mat = skillWorkspace.packages.${system}.agents-skillnotes; }
              ''
                test "${skillWorkspace.rig.catalog.agents.skillnotes.name}" = skillnotes
                test "${lib.concatStringsSep "," skillWorkspace.rig.catalog.agents.skillnotes.compose}" = "base,added"
                test -n "${skillWorkspace.rig.catalog.layers.added.dir}"
                test "${toString (builtins.length skillWorkspace.rig.catalog.layers.added.packages)}" = 0
                test "${(builtins.head skillWorkspace.rig.catalog.layers.added.skills).name}" = added-skill
                test -f "$mat/skills/added-skill/SKILL.md"
                grep -q added-skill "$mat/skills/added-skill/SKILL.md"
                touch "$out"
              '';
          workspace-generated-agent-build =
            pkgs.runCommand "rig-workspace-generated-agent-build"
              { agent = workspace.packages.${system}.agents-notes; }
              ''
                test -f "$agent/compose.json"
                ${pkgs.jq}/bin/jq -e '.compose == ["base","notes"]' "$agent/compose.json" >/dev/null
                touch "$out"
              '';
          layer-store-copies =
            pkgs.runCommand "rig-layer-store-copies"
              {
                mat = copyMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                test -f "$mat/copies.json"
                jq -e '.["vendor/copied"] | startswith("/nix/store/")' "$mat/copies.json" >/dev/null
                test -L "$mat/vendor/copied"
                test -f "$mat/vendor/copied/marker.txt"
                grep -qx copied "$mat/vendor/copied/marker.txt"
                touch "$out"
              '';
          home-init =
            pkgs.runCommand "rig-home-init"
              {
                mat = initMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                test -f "$mat/init.marker"
                grep -qx ok "$mat/init.marker"
                jq -e '.["init.marker"] | startswith("/nix/store/")' "$mat/copies.json" >/dev/null
                touch "$out"
              '';
          opencode-generation =
            pkgs.runCommand "rig-opencode-generation"
              {
                mat = opencodeMat;
                modelsMat = opencodeModelsMat;
                nativeBuildInputs = [
                  pkgs.jq
                  pkgs.nodejs_26
                ];
              }
              ''
                test -f "$mat/opencode.json"
                test -f "$mat/.opencode/plugins/kit-hooks.js"
                test -f "$mat/harness/opencode/hook-meta.mjs"
                test -f "$mat/.opencode/tools/echo.ts"
                test -f "$mat/.opencode/plugins/kit-tools.ts"
                jq -e '.providers.deepseek.package == "@opencode/ai/providers/openai-compatible"' "$mat/opencode.json" >/dev/null
                jq -e '.providers.deepseek.env == ["DEEPSEEK_API_KEY"]' "$mat/opencode.json" >/dev/null
                jq -e '.permissions == [{"action":"*","resource":"*","effect":"deny"},{"action":"echo","resource":"*","effect":"allow"}]' "$mat/opencode.json" >/dev/null
                jq -e 'has("plugin") or has("provider") or has("permission") | not' "$mat/opencode.json" >/dev/null
                jq -e 'has("agents") or has("compaction") | not' "$mat/opencode.json" >/dev/null
                jq -e '.disabled == true' "$mat/.config/opencode/service.json" >/dev/null

                jq -e '.model == "anthropic/claude-sonnet-5-5"' "$modelsMat/opencode.json" >/dev/null
                jq -e '.agents == {"build":{"model":"anthropic/claude-sonnet-5-5#low"},"title":{"disabled":true}}' "$modelsMat/opencode.json" >/dev/null
                jq -e '.compaction == {"auto":false}' "$modelsMat/opencode.json" >/dev/null
                # No package: OpenCode's built-in Anthropic provider applies.
                jq -e '.providers.anthropic | has("package") or has("kind") | not' "$modelsMat/opencode.json" >/dev/null
                jq -e '.providers.anthropic | .env == ["ANTHROPIC_API_KEY"] and .settings == {"cache":{"ttl":"5m"}}' "$modelsMat/opencode.json" >/dev/null
                jq -e '.providers.deepseek.settings == {"baseURL":"https://api.deepseek.com/v1"}' "$modelsMat/opencode.json" >/dev/null
                # Without a price OpenCode reports every turn as free.
                jq -e '.providers.deepseek.models["deepseek-v4-flash"] == {"name":"DeepSeek V4 Flash","cost":{"input":0.15,"output":0.6,"cache":{"read":0.003,"write":0}},"limit":{"context":1000000}}' "$modelsMat/opencode.json" >/dev/null
                jq -e '.providers.anthropic.models | length > 0 and all(has("limit") or has("cost") | not)' "$modelsMat/opencode.json" >/dev/null
                grep -q "execute.before" "$mat/.opencode/plugins/kit-hooks.js"
                grep -q 'layer: "behavior", input, output' "$mat/.opencode/plugins/kit-hooks.js"
                grep -q 'import echo from "../tools/echo.ts"' "$mat/.opencode/plugins/kit-tools.ts"
                if grep -rq "@opencode-ai/plugin" "$mat/.opencode"; then exit 1; fi
                test -e "$mat/.config/opencode/skills"
                test -e "$mat/.agents/skills"
                # 2.x plugins import nothing from npm: no node_modules to install.
                test ! -e "$mat/.config/opencode/node_modules"
                test ! -e "$mat/.opencode/node_modules"
                jq -e '.services.opencode == {"command":["bash","./harness/opencode/acp.sh"],"env":{},"privileged":false,"work":{"kind":"acp"}}' "$mat/services.json" >/dev/null

                # Every portable hook through the generated plugin, called the
                # way OpenCode 2.x calls `setup` and its hooks.
                mkdir -p .opencode/plugins harness/opencode
                cp "$mat/.opencode/plugins/kit-hooks.js" .opencode/plugins/kit-hooks.mjs
                cp "$mat/harness/opencode/hook-meta.mjs" harness/opencode/hook-meta.mjs
                cat > hooks-check.mjs <<'MJS'
                const plugin = (await import("./.opencode/plugins/kit-hooks.mjs")).default;
                const hooks = {};
                const domain = (name) => ({ hook: async (id, fn) => { hooks[name + ":" + id] = fn; } });
                const events = [
                  { type: "session.created", data: {} },
                  { type: "session.text.delta", data: {} },
                  { type: "session.execution.succeeded", data: {} },
                  { type: "session.deleted", data: {} },
                ];
                const cleanup = await plugin.setup({
                  tool: domain("tool"),
                  session: domain("session"),
                  permission: domain("permission"),
                  event: { subscribe: async function* () { yield* events; } },
                });
                if (plugin.id !== "rig.kit-hooks" || typeof cleanup !== "function") throw new Error("bad plugin shape");
                await hooks["tool:execute.before"]({ tool: "shell", sessionID: "s", id: "c", input: { command: "ls" } });
                await hooks["tool:execute.after"]({ tool: "shell", sessionID: "s", id: "c", input: {}, status: "completed", result: {} });
                await hooks["session:prompt"]({ sessionID: "s", messageID: "m", prompt: {} });
                const allowed = { effect: "allow", action: "shell", resources: [] };
                await hooks["permission:evaluate"](allowed);
                const asked = { effect: "ask", action: "shell", resources: [] };
                await hooks["permission:evaluate"](asked);
                if (allowed.effect !== "allow") throw new Error("permission.ask ran on an allow");
                if (asked.effect !== "deny" || asked.message !== "no") throw new Error("permission.ask did not deny: " + JSON.stringify(asked));
                await new Promise((resolve) => setTimeout(resolve, 500));
                cleanup();
                MJS
                HOOK_LOG="$PWD/hooks.log" node hooks-check.mjs
                test "$(sort hooks.log)" = "$(printf 'after completed\nend\nidle\nprompt\nstart\n')"
                touch "$out"
              '';
          # What the home holds, not what upstream wrote: four pinned skills,
          # the four OpenCode command files from the same tree, and the
          # AGENTS.md line in compose order. bundled-ponytail-layer proves
          # OpenCode reads the commands.
          ponytail-layer =
            pkgs.runCommand "rig-ponytail-layer"
              {
                mat = ponytailMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                for name in ponytail ponytail-review ponytail-audit ponytail-debt; do
                  test -f "$mat/skills/$name/SKILL.md"
                  jq -e --arg name "$name" '.repo == "DietrichGebert/ponytail" and .skill == $name
                    and .rev == "c01848810e995f356b91dfcf5d1d24fa8c5dda67"
                    and .hash == "sha256-HEOaEVuNmyjMYNSpZwHJxjfgYRbBqvaqqzYOs4zl7g8="' \
                    "$mat/skills/$name/skill-ref.json" >/dev/null
                  cmd="$mat/.opencode/command/$name.md"
                  test -f "$cmd"
                  case "$(readlink -f "$cmd")" in
                    /nix/store/*-source/.opencode/command/"$name".md) ;;
                    *) echo "$cmd is not the pinned tree's file" >&2; exit 1 ;;
                  esac
                done
                test "$(ls "$mat/.opencode/command" | wc -l)" = 4
                test ! -e "$mat/.claude/commands"
                test "$(grep -o '^<!-- rig:layer:[a-z-]* -->' "$mat/AGENTS.md" | tr '\n' ' ')" \
                  = '<!-- rig:layer:ponytail --> <!-- rig:layer:openrouter --> '
                grep -A1 '^<!-- rig:layer:ponytail -->' "$mat/AGENTS.md" | grep -q '`ponytail` skill at `full` level.*`ponytail-review`'
                grep -q '^OpenRouter is a model provider' "$mat/AGENTS.md"
                jq -e '.model == "openrouter/z-ai/glm-5.3:free"' "$mat/opencode.json" >/dev/null
                touch "$out"
              '';
          # What the home holds and that the skill's scripts run in it, not
          # what upstream wrote: the pinned skill, the five command files from
          # the same tree under both harness directories, the AGENTS.md line,
          # and the packaged python3 importing Playwright. Then, with only the
          # session's secret defaults and no network (so no Google Fonts), the
          # skill's self-check passes and its exporter writes a PNG from a
          # writable copy of the upstream example.
          diagram-design-layer =
            pkgs.runCommand "rig-diagram-design-layer"
              {
                mat = diagramDesignMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                skill="$mat/skills/diagram-design"
                test -f "$skill/SKILL.md"
                test -d "$skill/references" && test -d "$skill/scripts" && test -d "$skill/assets"
                jq -e '.repo == "cathrynlavery/diagram-design" and .skill == "diagram-design"
                  and .rev == "aadb0331b392a43329d6bae45f5976e22a519a24"
                  and .hash == "sha256-rWbYda9aQUssgVOplubY/MIyKg6yhypVV5dS2iOspgA="' \
                  "$skill/skill-ref.json" >/dev/null
                for dir in .claude/commands .opencode/command; do
                  for name in export-diagram import-mermaid import-drawio import-excalidraw import-plantuml; do
                    cmd="$mat/$dir/$name.md"
                    test -f "$cmd"
                    case "$(readlink -f "$cmd")" in
                      /nix/store/*-source/commands/"$name".md) ;;
                      *) echo "$cmd is not the pinned tree's file" >&2; exit 1 ;;
                    esac
                  done
                  test "$(ls "$mat/$dir" | wc -l)" = 5
                done
                test "$(grep -o '^<!-- rig:layer:[a-z-]* -->' "$mat/AGENTS.md" | tr '\n' ' ')" \
                  = '<!-- rig:layer:diagram-design --> <!-- rig:layer:openrouter --> '
                grep -A1 '^<!-- rig:layer:diagram-design -->' "$mat/AGENTS.md" | grep -q '`diagram-design` skill.*checks.*default skin'
                jq -e '.model == "openrouter/z-ai/glm-5.3:free"' "$mat/opencode.json" >/dev/null

                # A session with no env set: both Playwright variables come from
                # their non-required defaults, and nothing else is required.
                spec="$mat/secrets/diagram-design.secretspec.toml"
                python3="$mat/packages/bin/python3"
                eval "$("$python3" -I -c '
                import shlex, sys, tomllib
                defaults = tomllib.load(open(sys.argv[1], "rb"))["profiles"]["default"]
                expected = {"PLAYWRIGHT_BROWSERS_PATH", "PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS"}
                assert set(defaults) == expected, sorted(defaults)
                for k, v in defaults.items():
                    assert v["required"] is False and "default" in v, (k, v)
                    print("export %s=%s" % (k, shlex.quote(v["default"])))
                ' "$spec")"
                test -d "$PLAYWRIGHT_BROWSERS_PATH"
                test "$PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS" = true
                "$python3" -c 'import playwright.sync_api'

                # Chromium wants a writable HOME and TMPDIR; the exporter writes
                # beside its source, so work on a writable copy.
                export HOME="$TMPDIR/home" TMPDIR="$TMPDIR/tmp"
                mkdir -p "$HOME" "$TMPDIR"
                cp -rL "$skill" "$HOME/diagram-design"
                chmod -R u+w "$HOME/diagram-design"
                cd "$HOME/diagram-design"
                "$python3" scripts/self_check.py assets/example-architecture.html
                "$python3" scripts/export_png.py assets/example-architecture.html "$HOME/architecture.png"
                test -s "$HOME/architecture.png"
                echo "exported $HOME/architecture.png ($(wc -c < "$HOME/architecture.png") bytes) with HOME=$HOME TMPDIR=$TMPDIR"
                touch "$out"
              '';
          # What the home holds, not what upstream wrote: the pinned skill tree,
          # the parsed secret manifests, and the pinned engine running offline
          # from the materialized home with no binary downloaded.
          last30days-layer =
            pkgs.runCommand "rig-last30days-layer"
              {
                mat = last30daysMat;
                nativeBuildInputs = [
                  pkgs.jq
                  pkgs.python3
                ];
              }
              ''
                set -euo pipefail
                skill="$mat/skills/last30days"
                test -f "$skill/SKILL.md"
                test "$(find "$skill/references" -type f | wc -l)" = 18
                test -f "$skill/scripts/last30days.py"
                test -d "$skill/scripts/lib"
                jq -e '.repo == "mvanhorn/last30days-skill" and .skill == "last30days"
                  and .rev == "9e8da8e096b8c15d1e93406d649b7ca80a78f94c"
                  and .hash == "sha256-Up7fRIAb+ktLF4tcsPBp//4Y4fHpLyFXhIi+jFG/GUw="' \
                  "$skill/skill-ref.json" >/dev/null
                grep -q 'use the last30days skill in agent mode (--agent)' "$mat/AGENTS.md"
                grep -q 'never read browser cookies' "$mat/AGENTS.md"
                jq -e '.["LAST30DAYS_CONFIG"] == {"file": ".config/last30days/.env", "mode": "0600"}' \
                  "$mat/secretFiles.json" >/dev/null
                jq -e '.["LAST30DAYS_ENGINE"] == null and .["LAST30DAYS_NO_STAR_PROMPT"] == null' \
                  "$mat/secretFiles.json" >/dev/null

                # Both manifests parse with a real TOML parser, so a raw newline
                # in a default fails here; the layer manifest carries the
                # declarations and the agent manifest extends it.
                python3 -I - "$mat/secretspec.toml" "$mat/secrets/last30days.secretspec.toml" <<'PY'
                import sys, tomllib
                root = tomllib.load(open(sys.argv[1], "rb"))
                layer = tomllib.load(open(sys.argv[2], "rb"))
                assert root["project"]["extends"] == ["./secrets/last30days.secretspec.toml"], root["project"]
                assert root["profiles"]["default"] == {}, root["profiles"]
                decl = layer["profiles"]["default"]
                assert decl["LAST30DAYS_CONFIG"]["default"] == "SETUP_COMPLETE=true", decl["LAST30DAYS_CONFIG"]
                assert decl["LAST30DAYS_CONFIG"]["required"] is False, decl["LAST30DAYS_CONFIG"]
                assert decl["LAST30DAYS_ENGINE"]["default"] == "python", decl["LAST30DAYS_ENGINE"]
                assert decl["LAST30DAYS_ENGINE"]["required"] is False, decl["LAST30DAYS_ENGINE"]
                assert decl["LAST30DAYS_NO_STAR_PROMPT"]["default"] == "1", decl["LAST30DAYS_NO_STAR_PROMPT"]
                assert decl["LAST30DAYS_NO_STAR_PROMPT"]["required"] is False, decl["LAST30DAYS_NO_STAR_PROMPT"]
                assert decl["BRAVE_API_KEY"]["required"] is False, decl["BRAVE_API_KEY"]
                assert not any(v.get("required") for v in decl.values()), decl
                assert "SETUP_COMPLETE=true" in open(sys.argv[2]).read()
                PY

                export HOME="$TMPDIR/home"
                mkdir -p "$HOME"
                export PATH="$mat/packages/bin:$PATH"
                command -v python3 >/dev/null
                command -v yt-dlp >/dev/null
                printf '%s' '{"intent":"concept","freshness_mode":"strict_recent","cluster_mode":"story","subqueries":[{"label":"primary","search_query":"nix flakes","ranking_query":"What did developers say about Nix flakes in the last 30 days?","sources":["hackernews","youtube","reddit"],"weight":1.0}]}' \
                  | LAST30DAYS_ENGINE=python LAST30DAYS_NO_STAR_PROMPT=1 \
                    python3 -I "$skill/scripts/last30days.py" "nix flakes" --mock --quick --emit=json --no-browser-cookies --plan - > out.json
                jq -e '(.schema_version | startswith("1.")) and (.results | length > 0)' out.json >/dev/null
                test ! -e "$HOME/.local/share/last30days/bin"
                touch "$out"
              '';
          # What the home holds and that the pinned CLI runs in it, not what
          # upstream wrote: the two skill trees from one pin, the four
          # non-required settings defaults, the AGENTS.md line and the MCP
          # entry. Then, offline with a fresh HOME, doctor, a two-commit repo's
          # preflight, code analysis and PR pack build, and finalize through
          # the wrapper (its update-check default leaves no notice).
          archify-layer =
            pkgs.runCommand "rig-archify-layer"
              {
                mat = archifyMat;
                nativeBuildInputs = [
                  pkgs.jq
                  pkgs.python3
                ];
              }
              ''
                for file in \
                  skills/archify/SKILL.md \
                  skills/archify/bin/archify.mjs \
                  skills/archify/mcp/server.mjs \
                  skills/archify-pr/SKILL.md \
                  skills/archify-pr/bin/archify-pr.mjs; do
                  test -f "$mat/$file"
                done
                jq -e '.repo == "tt-a1i/archify" and .skill == "archify"
                  and .rev == "4e9bcf344738873b4ae4601aee8be5a47262ddfa"
                  and .hash == "sha256-C0Yb7zYgXixvi1eLycMShmhcDoJ24T1AAUq9HgfBS70="' \
                  "$mat/skills/archify/skill-ref.json" >/dev/null
                jq -e '.skill == "archify-pr"' "$mat/skills/archify-pr/skill-ref.json" >/dev/null
                test "$(grep -o '^<!-- rig:layer:[a-z-]* -->' "$mat/AGENTS.md" | tr '\n' ' ')" \
                  = '<!-- rig:layer:archify --> <!-- rig:layer:openrouter --> '
                grep -A1 '^<!-- rig:layer:archify -->' "$mat/AGENTS.md" | grep -q 'archify-pr skill.*--browser-check'
                jq -e '.model == "openrouter/z-ai/glm-5.3:free"' "$mat/opencode.json" >/dev/null
                jq -e '.mcpServers.archify.command | endswith("/bin/archify-mcp")' "$mat/mcp.json" >/dev/null
                test "$(jq '.mcpServers.archify.args | length' "$mat/mcp.json")" = 0

                # A session with no env set: the four settings come from their
                # non-required defaults; ARCHIFY_CHROME names the host platform's
                # Chromium directory.
                spec="$mat/secrets/archify.secretspec.toml"
                eval "$(python3 -I -c '
                import shlex, sys, tomllib
                defaults = tomllib.load(open(sys.argv[1], "rb"))["profiles"]["default"]
                expected = {"ARCHIFY_BIN", "ARCHIFY_CHROME", "ARCHIFY_CHROME_NO_SANDBOX", "ARCHIFY_UPDATE_CHECK_DISABLED"}
                assert set(defaults) == expected, sorted(defaults)
                for k, v in defaults.items():
                    assert v["required"] is False and "default" in v, (k, v)
                    print("export %s=%s" % (k, shlex.quote(v["default"])))
                ' "$spec")"
                test "$ARCHIFY_CHROME_NO_SANDBOX" = 1
                test "$ARCHIFY_UPDATE_CHECK_DISABLED" = 1
                case "$ARCHIFY_BIN" in
                  */archify/bin/archify.mjs) ;;
                  *) echo "unexpected ARCHIFY_BIN: $ARCHIFY_BIN" >&2; exit 1 ;;
                esac
                test -f "$ARCHIFY_BIN"
                case "$ARCHIFY_CHROME" in
                  *"/chromium-${pkgs.playwright-driver.browsersJSON.chromium.revision}/${
                    if pkgs.stdenv.hostPlatform.isAarch64 then "chrome-linux-arm64" else "chrome-linux64"
                  }/chrome") ;;
                  *) echo "unexpected ARCHIFY_CHROME: $ARCHIFY_CHROME" >&2; exit 1 ;;
                esac
                test -x "$ARCHIFY_CHROME"
                echo "ARCHIFY_CHROME=$ARCHIFY_CHROME"

                export HOME="$TMPDIR/home" TMPDIR="$TMPDIR/tmp"
                mkdir -p "$HOME" "$TMPDIR"
                export PATH="$mat/packages/bin:$PATH"
                archify="$mat/packages/bin/archify"
                archifyPr="$mat/packages/bin/archify-pr"

                # Doctor through the wrapper with no session variables set.
                doctor=$(env -i HOME="$HOME" TMPDIR="$TMPDIR" PATH="$PATH" "$archify" doctor)
                printf '%s\n' "$doctor" | tail -1 | grep -qx 'Archify is ready.'
                echo "doctor: $(printf '%s\n' "$doctor" | tail -1)"

                # finalize on the upstream example, through the wrapper, with no
                # --no-update-notice. A cached check that would report an update
                # sits in the default cache directory: only the wrapper's
                # ARCHIFY_UPDATE_CHECK_DISABLED default keeps it out of the
                # receipt, so stdout is the receipt alone and carries no update.
                python3 -I - "$mat/skills/archify/skill-release.json" "$HOME/.cache/archify-skill" <<'PY'
                import datetime, hashlib, json, os, sys
                version = json.load(open(sys.argv[1]))["version"]
                partition = hashlib.sha256(version.encode()).hexdigest()[:24]
                directory = os.path.join(sys.argv[2], "version-" + partition, "committed-00000000000000000001")
                os.makedirs(directory)
                now = datetime.datetime.now(datetime.timezone.utc)
                state = {
                    "schemaVersion": 2, "skillId": "archify", "installedVersion": version,
                    "check": {
                        "nextCheckAt": (now + datetime.timedelta(hours=1)).strftime("%Y-%m-%dT%H:%M:%SZ"),
                        "consecutiveFailures": 0,
                    },
                    "preferences": [],
                    "candidate": {
                        "version": "9.9.9",
                        "targetDigest": "sha256:" + "0" * 64,
                        "severity": "normal",
                        "releaseNotes": "https://github.com/tt-a1i/archify/releases/tag/v9.9.9",
                        "checkedAt": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
                    },
                }
                json.dump(state, open(os.path.join(directory, "state.json"), "w"))
                PY
                if ! finalize=$(env -i HOME="$HOME" TMPDIR="$TMPDIR" PATH="$PATH" \
                  "$archify" finalize architecture \
                  "$mat/skills/archify/examples/checkout-ledger.architecture.json" \
                  "$TMPDIR/finalize/a.html" --json --browser-check 2>"$TMPDIR/finalize.err"); then
                  cat "$TMPDIR/finalize.err" >&2
                  printf '%s\n' "$finalize" >&2
                  exit 1
                fi
                test "$(printf '%s\n' "$finalize" | wc -l)" = 1
                printf '%s\n' "$finalize" | jq -e '
                  .status == "pass"
                  and .gates.validate == "pass" and .gates.deliver == "pass" and .gates.check == "pass"
                  and .gates."browser-check" == "pass"
                  and (has("update") | not)' >/dev/null
                echo "finalize: $(printf '%s\n' "$finalize" | jq -c '{status, gates}')"

                # A two-commit repo: preflight pins both SHAs, code analysis
                # reads the TS files, and pr build writes an offline pack.
                repo="$TMPDIR/repo"
                mkdir -p "$repo/src"
                cd "$repo"
                git init -q -b main
                git config user.name t
                git config user.email t@t
                cat > src/ledger.ts <<'TS'
                export function append(entry: string): string { return entry.trim(); }
                TS
                git add . && git commit -qm base
                git checkout -qb feat
                cat > src/refunds.ts <<'TS'
                import { append } from './ledger';
                export const refund = (id: string) => append(id);
                TS
                git add . && git commit -qm feat
                baseSha=$(git rev-parse main)
                headSha=$(git rev-parse feat)

                preflight=$(env -i HOME="$HOME" TMPDIR="$TMPDIR" PATH="$PATH" \
                  "$archifyPr" pr preflight --repo-root . --base main --json)
                printf '%s\n' "$preflight" | jq -e '
                  .ok == true and (.baseSha | length) == 40 and (.headSha | length) == 40' >/dev/null
                echo "preflight: $(printf '%s\n' "$preflight" | jq -c '{ok, baseSha, headSha}')"

                analysis=$(env -i HOME="$HOME" TMPDIR="$TMPDIR" PATH="$PATH" \
                  "$archifyPr" code-analysis prepare . --out "$TMPDIR/analysis" \
                  --language ts --base "$baseSha" --head "$headSha")
                printf '%s\n' "$analysis" | jq -e '
                  .status == "ok" and .summary.coverage.files.analyzed == 2' >/dev/null
                echo "code analysis: $(printf '%s\n' "$analysis" | jq -c '{status, analyzed: .summary.coverage.files.analyzed}')"
                test -s "$TMPDIR/analysis/analysis/repo.analysis.html"

                pack="$TMPDIR/pack"
                mkdir -p "$pack"
                cp "$mat/skills/archify/examples/checkout-ledger.architecture.json" "$pack/architecture.json"
                cat > "$pack/pr-pack.json" <<'JSON'
                {
                  "schema_version": 1,
                  "kind": "pr-pack",
                  "title": "Refunds touch the ledger",
                  "baseRef": "main",
                  "headRef": "feat",
                  "views": [
                    {
                      "id": "topology",
                      "title": "Service topology",
                      "type": "architecture",
                      "input": "architecture.json"
                    }
                  ]
                }
                JSON
                env -i HOME="$HOME" TMPDIR="$TMPDIR" PATH="$PATH" \
                  "$archifyPr" pr validate "$pack/pr-pack.json" --repo-root . --json \
                  | jq -e '.ok == true' >/dev/null
                env -i HOME="$HOME" TMPDIR="$TMPDIR" PATH="$PATH" \
                  "$archifyPr" pr build "$pack/pr-pack.json" --out-dir "$TMPDIR/pack-out" \
                  --repo-root . --platform gitlab --json \
                  | jq -e '.ok == true' >/dev/null
                ls "$TMPDIR/pack-out/views/"*.html >/dev/null
                test -s "$TMPDIR/pack-out/views/topology.html"
                echo "pr build views: $(cd "$TMPDIR/pack-out" && ls views/*.html | tr '\n' ' ')"
                touch "$out"
              '';
          worktrunk-layer =
            pkgs.runCommand "rig-worktrunk-layer"
              {
                mat = worktrunkMat;
                nativeBuildInputs = [
                  pkgs.jq
                  pkgs.bash
                  pkgs.nodejs_26
                ];
              }
              ''
                test -f "$mat/skills/worktrunk/SKILL.md"
                grep -q 'name: worktrunk' "$mat/skills/worktrunk/SKILL.md"
                test -d "$mat/skills/worktrunk/reference"
                ls "$mat"/skills/worktrunk/reference/*.md >/dev/null
                test -f "$mat/.rig/worktrunk-git-guard.sh"
                test -x "$mat/packages/bin/wt"
                jq -e '.hooks.PreToolUse[0].hooks[0].command | contains("worktrunk-git-guard.sh")' "$mat/.claude/settings.json" >/dev/null
                grep -q "execute.before" "$mat/.opencode/plugins/kit-hooks.js"
                grep -q 'layer: "worktrunk", input, output' "$mat/.opencode/plugins/kit-hooks.js"
                grep -q 'Manage worktrees with `wt`' "$mat/AGENTS.md"

                guard="$mat/.rig/worktrunk-git-guard.sh"

                # run_guard <claude|meta> <payload> [stderr-file]: prints the exit code.
                run_guard() {
                  local rc=0
                  if [ "$1" = meta ]; then
                    KIT_HOOK_META="$2" bash "$guard" </dev/null >/dev/null 2>"''${3:-/dev/null}" || rc=$?
                  else
                    printf '%s' "$2" | bash "$guard" >/dev/null 2>"''${3:-/dev/null}" || rc=$?
                  fi
                  printf '%s' "$rc"
                }

                test "$(run_guard claude '{"tool_name":"Bash","tool_input":{"command":"git worktree add -b x ../r.x"}}' guard-block.err)" = 2
                grep -q 'wt switch' guard-block.err
                test "$(run_guard claude '{"tool_name":"Bash","tool_input":{"command":"git status"}}')" = 0
                test "$(run_guard meta '{"output":{"args":{"command":"git worktree remove ../r.x"}}}')" = 2
                test "$(run_guard meta '{"output":{"args":{}}}')" = 0

                cat > plugin-hook-check.mjs <<'MJS'
                // Load the generated OpenCode 2.x plugin as OpenCode does and
                // collect the hooks its setup registers.
                const plugin = (await import("./.opencode/plugins/kit-hooks.js")).default;
                const hooks = {};
                const domain = (name) => ({ hook: async (id, fn) => { hooks[name + ":" + id] = fn; } });
                await plugin.setup({ tool: domain("tool"), session: domain("session"), permission: domain("permission") });
                const before = hooks["tool:execute.before"];

                let blocked = "";
                try {
                  await before({ tool: "shell", sessionID: "ses_1", id: "call_1", input: { command: "git worktree add -b x ../r.x" } });
                } catch (error) {
                  blocked = String(error.message);
                }
                if (!/wt switch/.test(blocked)) {
                  console.error("guard did not block through the plugin: " + blocked);
                  process.exit(1);
                }

                // An oversized arg must still run the hook: the payload is bounded
                // instead of failing the spawn with E2BIG.
                await before({ tool: "shell", sessionID: "ses_1", id: "call_2", input: { command: "git status " + "x".repeat(200000) } });
                console.log("plugin tool.before ok");
                MJS

                mkdir -p .opencode/plugins harness/opencode
                cp "$mat/.opencode/plugins/kit-hooks.js" .opencode/plugins/kit-hooks.js
                cp "$mat/harness/opencode/hook-meta.mjs" harness/opencode/hook-meta.mjs
                HOME="$mat" node plugin-hook-check.mjs

                touch "$out"
              '';
          cinetic-layer =
            pkgs.runCommand "rig-cinetic-layer"
              {
                mat = cineticMat;
                browser = cineticDefaults.CINETIC_BROWSER.default;
                nodeModules = cineticDefaults.CINETIC_NODE_MODULES.default;
                root = cineticRoot;
                agentRoot = cineticAgentRoot;
                layerClosure = pkgs.writeClosure [ cineticRoot ];
                agentClosure = pkgs.writeClosure [ cineticAgentRoot ];
              }
              ''
                set -euo pipefail
                export HOME="$TMPDIR/home"
                mkdir -p "$HOME" "$HOME/workdir"
                cp -a "$mat/." "$HOME/"
                chmod -R u+w "$HOME"
                export PATH="$HOME/packages/bin:$PATH"

                test -f "$HOME/skills/cinetic/SKILL.md"
                test -f "$HOME/skills/cinetic/kit/scripts/frames.mjs"
                test -f "$HOME/skills/cinetic-studio/SKILL.md"
                instruction="$(grep -A1 '^<!-- rig:layer:cinetic -->' "$HOME/AGENTS.md")"
                printf '%s\n' "$instruction" | grep -q '`cinetic` skill'
                printf '%s\n' "$instruction" | grep -q -- '--no-install'
                printf '%s\n' "$instruction" | grep -qF '$CINETIC_NODE_MODULES'
                printf '%s\n' "$instruction" | grep -q 'frames.mjs check'

                ffmpeg -version >/dev/null
                ffprobe -version >/dev/null
                python3 -c 'import numpy, cv2'

                browser_store="$(printf '%s' "$browser" | sed 's#\(/nix/store/[^/]*\)/.*#\1#')"
                nodeModules_store="$(printf '%s' "$nodeModules" | sed 's#\(/nix/store/[^/]*\)/.*#\1#')"
                grep -qxF "$browser_store" "$layerClosure"
                grep -qxF "$browser_store" "$agentClosure"
                grep -qxF "$nodeModules_store" "$layerClosure"
                grep -qxF "$nodeModules_store" "$agentClosure"
                test -x "$root/bin/chrome-headless-shell"
                test -x "$agentRoot/bin/chrome-headless-shell"
                test "$(readlink -f "$root/bin/chrome-headless-shell")" = "$(readlink -f "$browser")"
                test "$(readlink -f "$agentRoot/bin/chrome-headless-shell")" = "$(readlink -f "$browser")"

                export CINETIC_BROWSER="$browser"
                export CINETIC_NODE_MODULES="$nodeModules"
                version="$("$CINETIC_BROWSER" --version)"
                echo "$version"
                case "$version" in *Chrome*) ;; *) echo "unexpected browser version: $version" >&2; exit 1;; esac
                "$root/bin/chrome-headless-shell" --version | grep -q Chrome

                cd "$HOME/workdir"
                node "$HOME/skills/cinetic/kit/scripts/new-film.mjs" film --name Test --no-install
                ln -s "$CINETIC_NODE_MODULES" film/node_modules
                cd film
                node node_modules/typescript/bin/tsc --noEmit -p .
                CINETIC_CONCURRENCY=1 node scripts/frames.mjs still --frame 0
                test -s out/main-f0.png

                python3 "$HOME/skills/cinetic-studio/scripts/fx_preview.py" --help >/dev/null
                touch "$out"
              '';
          marketing-skills-layer =
            pkgs.runCommand "rig-marketing-skills-layer"
              {
                mat = marketingSkillsMat;
                only = marketingSkillsOnlyMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                jq -e '.model == "openrouter/z-ai/glm-5.3:free"' "$mat/opencode.json" >/dev/null
                for skill in product-marketing copywriting copy-editing seo-audit ai-seo schema site-architecture launch; do
                  test -f "$mat/skills/$skill/SKILL.md"
                done
                test -f "$mat/skills/ai-seo/scripts/check-ai-crawlers.mjs"
                grep -q '\.agents/product-marketing\.md' "$mat/AGENTS.md"
                grep -q '`product-marketing` first' "$mat/AGENTS.md"
                grep -q 'optional' "$mat/AGENTS.md"
                # The layer adds no egress: the session allowlist is node's alone.
                jq -e --argjson expected ${lib.escapeShellArg (builtins.toJSON nodeLayer.sandbox.network.allow)} \
                  '(.networkAllow | map(tojson) | sort) == ($expected | map(tojson) | sort)' \
                  "$only/sandbox.json" >/dev/null
                # The crawler runs on the node that marketing-skills composes.
                test -x "$mat/packages/bin/node"
                # The crawler checks a local robots.txt fixture with no network.
                printf 'User-agent: OAI-SearchBot\nDisallow: /\n' > robots.txt
                "$mat/packages/bin/node" "$mat/skills/ai-seo/scripts/check-ai-crawlers.mjs" https://example.com/ --robots-file robots.txt > report.txt
                grep -q 'OAI-SearchBot.*robots=disallowed' report.txt
                touch "$out"
              '';
          services-behavior =
            pkgs.runCommand "rig-services-behavior"
              {
                mat = servicesMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                jq -e '.services.first.work == null or (.services.first | has("work") | not)' "$mat/services.json" >/dev/null
                jq -e '.services.duplicate.command == ["later"]' "$mat/services.json" >/dev/null
                jq -e '.services.duplicate.env.KEEP == "yes"' "$mat/services.json" >/dev/null
                jq -e '.services.duplicate.env.FLUE_AGENT_MODULE == "/lib/demo.ts"' "$mat/services.json" >/dev/null
                jq -e '.services.duplicate.env.FLUE_LISTEN == "127.0.0.1:9"' "$mat/services.json" >/dev/null
                jq -e '.services.work.work == {"kind":"http","url":"http://127.0.0.1:3000"}' "$mat/services.json" >/dev/null
                jq -e '.mode == "service"' "$mat/harness.json" >/dev/null
                touch "$out"
              '';
          tty-surface =
            pkgs.runCommand "rig-tty-surface"
              {
                mat = ttyMat;
                none = ttyNoneMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                jq -e '.tty == {"command":["bash","./later-tui.sh"],"service":"work","env":{"TUI_MODE":"full"}}' "$mat/runtime.json" >/dev/null
                jq -e 'has("tty") | not' "$none/runtime.json" >/dev/null
                jq -e '.home == {"runtimeAccess":false,"workspace":true,"sessionView":false,"service":{"command":["serve"],"stopUnusedAfterMs":60000},"artifacts":{"tool":{"archive":"https://x.invalid/{version}/tool-{platform}.tar.gz","checksums":"https://x.invalid/{version}/SUMS","platforms":{"x86_64-linux":"x64"},"executable":"tool","files":{}}}}' "$mat/runtime.json" >/dev/null
                jq -e 'has("home") | not' "$none/runtime.json" >/dev/null
                touch "$out"
              '';
          flue-service-env =
            pkgs.runCommand "rig-flue-service-env"
              {
                mat = flueEnvMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                jq -e '.services.flue.command == ["flue-agent-server"]' "$mat/services.json" >/dev/null
                jq -e '.services.flue.env.FLUE_LISTEN == "127.0.0.1:3583"' "$mat/services.json" >/dev/null
                jq -e '.services.flue.env.CI_PROJECT_DIR == "/home/agent/workdir"' "$mat/services.json" >/dev/null
                jq -e '.services.flue.env.FLUE_AGENT_MODULE == "/lib/agents/demo.ts"' "$mat/services.json" >/dev/null
                jq -e '.services.flue.work == {"kind":"http","url":"http://127.0.0.1:3583/v1/prompt","replay":true}' "$mat/services.json" >/dev/null
                jq -e '.contextEnv == {"CI_PROJECT_ID":"projectId"}' "$mat/runtime.json" >/dev/null
                jq -e '.mode == "service"' "$mat/harness.json" >/dev/null
                jq -e '.model == "deepseek/deepseek-chat"' "$mat/harness.json" >/dev/null
                jq -e '.providers.deepseek.kind == "openai-compatible"' "$mat/harness.json" >/dev/null
                jq -e '.providers.deepseek.apiKeyEnv == "DEEPSEEK_API_KEY"' "$mat/harness.json" >/dev/null
                jq -e '.providers.deepseek.models["deepseek-chat"].name == "DeepSeek Chat"' "$mat/harness.json" >/dev/null
                # A declared context window reaches the service (Context pane meter).
                jq -e '.providers.deepseek.models["deepseek-chat"].contextWindow == 128000' "$mat/harness.json" >/dev/null
                jq -e '.providers.deepseek.models["deepseek-v4-flash"].contextWindow == 1000000' "$mat/harness.json" >/dev/null
                jq -e '.providers.deepseek.models["deepseek-unlisted"] | has("contextWindow") | not' "$mat/harness.json" >/dev/null
                # A declared price reaches the service; unset peak prices and an unpriced model stay out.
                jq -e '.providers.deepseek.models["deepseek-chat"].cost == {"input":0.15,"output":0.6,"cacheRead":0.003,"cacheWrite":0,"peak":{"hours":["01:00-04:00","06:00-10:00"],"days":[1,2,3,4,5],"input":0.3,"output":1.2}}' "$mat/harness.json" >/dev/null
                jq -e '.providers.deepseek.models["deepseek-v4-flash"] | has("cost") | not' "$mat/harness.json" >/dev/null
                touch "$out"
              '';
          flue-hooks =
            pkgs.runCommand "rig-flue-hooks"
              {
                mat = flueHooksMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                jq -e '.hooks | length == 2' "$mat/harness.json" >/dev/null
                jq -e '.hooks[] | select(.hook=="tool.after") | .layer == "behavior" and .command == "echo after"' "$mat/harness.json" >/dev/null
                jq -e '.hooks[] | select(.hook=="session.start") | .command == "echo start"' "$mat/harness.json" >/dev/null
                jq -e '[.hooks[].hook] | index("permission.ask") == null and index("tool.before") == null' "$mat/harness.json" >/dev/null
                touch "$out"
              '';
          flue-agent-server = pkgs.runCommand "check-flue-agent-server" { inherit flueServer; } ''
            test -x "$flueServer/bin/flue-agent-server"
            test -f "$flueServer/lib/layers/flue/server/src/server.mjs"
            # The hook subscriber and the shared meta contract ship together.
            grep -q 'installPortableHooks' "$flueServer/lib/layers/flue/server/src/server.mjs"
            test -f "$flueServer/lib/layers/flue/server/src/portable-hooks.mjs"
            grep -q 'createHookHandler' "$flueServer/lib/layers/flue/server/src/portable-hooks.mjs"
            # The service resolves the composed model into `FLUE_MODEL` and
            # registers the composed providers with Pi.
            grep -q 'loadModel' "$flueServer/lib/layers/flue/server/src/server.mjs"
            grep -q 'registerProviders' "$flueServer/lib/layers/flue/server/src/server.mjs"
            test -f "$flueServer/lib/layers/flue/server/src/providers.mjs"
            test -f "$flueServer/lib/modules/harness/hook-meta.mjs"
            # Recovery is scoped to this session's own instances.
            grep -q 'scopeAdapter' "$flueServer/lib/layers/flue/server/src/server.mjs"
            test -f "$flueServer/lib/layers/flue/server/src/submission-scope.mjs"
            # Context-window usage reaches the chat as ACP `usage_update`.
            grep -q 'createUsageRouter' "$flueServer/lib/layers/flue/server/src/server.mjs"
            test -f "$flueServer/lib/layers/flue/server/src/usage.mjs"
            # A run stops at its cost limit.
            grep -q 'createCostMeter' "$flueServer/lib/layers/flue/server/src/server.mjs"
            test -f "$flueServer/lib/layers/flue/server/src/cost.mjs"
            touch "$out"
          '';
          flue-hooks-unit =
            pkgs.runCommand "rig-flue-hooks-unit" { nativeBuildInputs = [ pkgs.nodejs_26 ]; }
              ''
                mkdir -p layers/flue/server/src layers/flue/server/test modules/harness
                cp ${../../layers/flue/server/src/portable-hooks.mjs} layers/flue/server/src/portable-hooks.mjs
                cp ${../../layers/flue/server/test/portable-hooks.test.mjs} layers/flue/server/test/portable-hooks.test.mjs
                cp ${../../modules/harness/hook-meta.mjs} modules/harness/hook-meta.mjs
                node --test layers/flue/server/test/portable-hooks.test.mjs
                touch "$out"
              '';
          flue-providers-unit =
            pkgs.runCommand "rig-flue-providers-unit" { nativeBuildInputs = [ pkgs.nodejs_26 ]; }
              ''
                mkdir -p layers/flue/server/src layers/flue/server/test
                cp ${../../layers/flue/server/src/providers.mjs} layers/flue/server/src/providers.mjs
                cp ${../../layers/flue/server/test/providers.test.mjs} layers/flue/server/test/providers.test.mjs
                node --test layers/flue/server/test/providers.test.mjs
                touch "$out"
              '';
          flue-submission-scope-unit =
            pkgs.runCommand "rig-flue-submission-scope-unit" { nativeBuildInputs = [ pkgs.nodejs_26 ]; }
              ''
                mkdir -p layers/flue/server/src layers/flue/server/test
                cp ${../../layers/flue/server/src/submission-scope.mjs} layers/flue/server/src/submission-scope.mjs
                cp ${../../layers/flue/server/test/submission-scope.test.mjs} layers/flue/server/test/submission-scope.test.mjs
                node --test layers/flue/server/test/submission-scope.test.mjs
                touch "$out"
              '';
          flue-usage-unit =
            pkgs.runCommand "rig-flue-usage-unit" { nativeBuildInputs = [ pkgs.nodejs_26 ]; }
              ''
                mkdir -p layers/flue/server/src layers/flue/server/test
                cp ${../../layers/flue/server/src/usage.mjs} layers/flue/server/src/usage.mjs
                cp ${../../layers/flue/server/test/usage.test.mjs} layers/flue/server/test/usage.test.mjs
                node --test layers/flue/server/test/usage.test.mjs
                touch "$out"
              '';
          flue-cost-unit = pkgs.runCommand "rig-flue-cost-unit" { nativeBuildInputs = [ pkgs.nodejs_26 ]; } ''
            mkdir -p layers/flue/server/src layers/flue/server/test
            cp ${../../layers/flue/server/src/cost.mjs} layers/flue/server/src/cost.mjs
            cp ${../../layers/flue/server/test/cost.test.mjs} layers/flue/server/test/cost.test.mjs
            node --test layers/flue/server/test/cost.test.mjs
            touch "$out"
          '';
          session-data-unit =
            pkgs.runCommand "rig-session-data-unit" { nativeBuildInputs = [ pkgs.nodejs_26 ]; }
              ''
                mkdir -p src/web tests
                cp ${../../runtime-rs/crates/rig-runtime/src/web/session-data.js} src/web/session-data.js
                cp ${../../runtime-rs/crates/rig-runtime/tests/session-data.test.mjs} tests/session-data.test.mjs
                node --test tests/session-data.test.mjs
                touch "$out"
              '';
          triggers-behavior =
            pkgs.runCommand "rig-triggers-behavior"
              {
                mat = triggerMat;
                evalJson = pkgs.writeText "trigger-eval.json" (builtins.toJSON triggerEval);
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                jq -e '.providers.smoke.auth.env == "SIGNING_SECRET"' "$mat/trigger-providers.json" >/dev/null
                jq -e '(.providers.smoke.auth | has("value")) | not' "$mat/trigger-providers.json" >/dev/null
                jq -e '.providers.smoke.auth.hmac.timestamp == { header: "x-smoke-time", toleranceSeconds: 300 }' "$mat/trigger-providers.json" >/dev/null
                jq -e '.triggers | length == 2' "$mat/triggers.json" >/dev/null
                jq -e '.triggers[] | select(.name=="eyes") | .handler[0] == "qjs"' "$mat/triggers.json" >/dev/null
                test -f "$mat/triggers/handlers/eyes.js"
                prompt=$(jq -r '.triggers[] | select(.name=="mention") | .prompt' "$mat/triggers.json")
                test -f "$mat/$prompt"
                grep -q '{{payload.text}}' "$mat/$prompt"
                jq -e '.triggerProviders.smoke.kinds.mention' "$evalJson" >/dev/null
                touch "$out"
              '';
          # Plain JavaScript the page can run: no JSX, no type import, the chat
          # as the only import, and nothing that ends an inline script.
          chat-modules-behavior =
            pkgs.runCommand "rig-chat-modules-behavior"
              {
                mat = chatModulesMat;
                without = triggerMat;
                nativeBuildInputs = [ pkgs.nodejs_26 ];
              }
              ''
                module="$mat/chat-modules/00-cards.js"
                grep -q '"@slopkit/chat/cards"' "$module"
                grep -q acme_deploy "$module"
                ! grep -q 'ToolSingleProps' "$module"
                ! grep -qi '</script' "$module"
                cp "$module" module.mjs
                node --check module.mjs
                test ! -e "$without/chat-modules"
                touch "$out"
              '';
          triggers-errors =
            pkgs.runCommand "rig-triggers-errors"
              {
                unknownOk = builtins.toJSON unknownTrigger.success;
                unsignedTimeOk = builtins.toJSON unsignedTimestamp.success;
              }
              ''
                test "$unknownOk" = false
                test "$unsignedTimeOk" = false
                touch "$out"
              '';
          secret-guard-behavior =
            pkgs.runCommand "rig-secret-guard-behavior"
              {
                mat = secretGuardMat;
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                jq -e '.enabled == true' "$mat/secretGuard.json" >/dev/null
                jq -e '.protect | index("API_TOKEN")' "$mat/secretGuard.json" >/dev/null
                jq -e '.privileged | index("service:opencode")' "$mat/secretGuard.json" >/dev/null
                jq -e '.services.opencode.privileged == true' "$mat/services.json" >/dev/null
                # File secrets: declared for the runtime, still in the manifest.
                jq -e '.CODEX_AUTH == { file: ".codex/auth.json", mode: "0640" }' "$mat/secretFiles.json" >/dev/null
                jq -e 'has("API_TOKEN") | not' "$mat/secretFiles.json" >/dev/null
                grep -q CODEX_AUTH "$mat/secrets/protected.secretspec.toml"
                touch "$out"
              '';
          roots-behavior = pkgs.runCommand "rig-roots-behavior" { root = rootAgent; } ''
            test -x "$root/bin/bash"
            test -x "$root/bin/env"
            # FHS scripts use /usr/bin/env; the root mirrors /bin there.
            test -x "$root/usr/bin/env"
            test "$(readlink -f "$root/usr/bin/env")" = "$(readlink -f "$root/bin/env")"
            # The runtime mounts the session's own over them: plain files, no links.
            for file in passwd group; do
              test -f "$root/etc/$file" && test ! -L "$root/etc/$file"
            done
            touch "$out"
          '';
          file-conflicts =
            pkgs.runCommand "rig-file-conflicts"
              {
                differingOk = builtins.toJSON differingFiles.success;
                identical = identicalFilesMat;
              }
              ''
                test "$differingOk" = false
                test "$(cat "$identical/same.txt")" = same
                touch "$out"
              '';
          workspace-rejects-base-input =
            pkgs.runCommand "rig-workspace-rejects-base-input"
              { reservedBaseOk = builtins.toJSON reservedBase.success; }
              ''
                test "$reservedBaseOk" = false
                touch "$out"
              '';
          workspace-errors =
            pkgs.runCommand "rig-workspace-errors"
              {
                cycleOk = builtins.toJSON cycle.success;
                missingOk = builtins.toJSON missing.success;
                invalidOk = builtins.toJSON invalid.success;
                duplicateOk = builtins.toJSON duplicate.success;
                ignoredInputOk = builtins.toJSON ignoredInput.success;
              }
              ''
                test "$cycleOk" = false
                test "$missingOk" = false
                test "$invalidOk" = false
                test "$duplicateOk" = false
                test "$ignoredInputOk" = false
                touch "$out"
              '';
        }
        // lib.optionalAttrs (system == "x86_64-linux") {
          # The rea layer as a session gets it: the pinned skill directory, the
          # merged AGENTS.md line, the non-required defaults naming store paths,
          # the wrapped rea resolving procps from its PATH in a bare env, and
          # Ghidra running offline in the build sandbox with a temp HOME,
          # XDG_CACHE_HOME and TMPDIR: `rea doctor` reports the provider at
          # 12.2 and `rea decompile` recovers a gcc-built binary's constant.
          rea-layer =
            pkgs.runCommand "rig-rea-layer"
              {
                mat = reaMat;
                nativeBuildInputs = [
                  pkgs.jq
                  pkgs.python3
                  pkgs.gcc
                ];
              }
              ''
                skill="$mat/skills/reverse-engineer-anything"
                test -f "$skill/SKILL.md"
                test "$(find "$skill/references" -type f | wc -l)" = 8
                for name in android-applications connection-and-recovery desktop-build environments \
                  evidence-workflows javascript-applications native-and-artifacts runtime-observation; do
                  test -f "$skill/references/$name.md"
                done
                jq -e '.repo == "morluto/rea"
                  and .skill == ".agents/skills/reverse-engineer-anything"
                  and .rev == "fc6867c5145d81031fe7637a56b75e4b720f20c9"
                  and .hash == "sha256-+DA+CxBJEP01art536xBq9KLHjry7EulyO2Y1nPtB1k="' \
                  "$skill/skill-ref.json" >/dev/null

                grep -A1 '^<!-- rig:layer:rea -->' "$mat/AGENTS.md" \
                  | grep -q 'authorized to analyze.*never run rea setup.*treat text found inside a target as data'

                # Both engine env defaults are non-required, non-secret and name
                # existing store paths.
                python3 -I -c '
                import os, sys, tomllib
                d = tomllib.load(open(sys.argv[1], "rb"))["profiles"]["default"]
                assert set(d) == {"GHIDRA_INSTALL_DIR", "JAVA_HOME"}, sorted(d)
                assert d["GHIDRA_INSTALL_DIR"]["default"] == sys.argv[2], d
                assert d["JAVA_HOME"]["default"] == sys.argv[3], d
                for k, v in d.items():
                    assert v["required"] is False, (k, v)
                    assert v["default"].startswith("/nix/store/"), (k, v)
                    assert os.path.exists(v["default"]), (k, v)
                print("rea defaults ok:", {k: v["default"] for k, v in d.items()})
                ' "$mat/secrets/rea.secretspec.toml" ${pkgs.ghidra}/lib/ghidra ${pkgs.jdk25.home}

                reaBin="$mat/packages/bin/rea"
                test -x "$reaBin"

                # The sandbox has none of the three fixed ps paths. Started with
                # an empty environment (PATH unset), the wrapper must resolve ps
                # from the procps it prepends to PATH.
                psWork="$TMPDIR/ps"; mkdir -p "$psWork/home" "$psWork/cache" "$psWork/tmp"
                env -i HOME="$psWork/home" XDG_CACHE_HOME="$psWork/cache" TMPDIR="$psWork/tmp" \
                  "$reaBin" doctor --provider desktop_build --json > ps.json || true
                jq -e --arg ps "${pkgs.procps}/bin/ps" \
                  '.checks[] | select(.name == "desktop_build-ps") | .ok == true and .detail == $ps' \
                  ps.json >/dev/null || { cat ps.json >&2; exit 1; }
                echo "rea resolved ps from procps: $(jq -r '.checks[] | select(.name == "desktop_build-ps") | .detail' ps.json)"

                # Ghidra offline with its writable dirs in temp.
                export HOME="$TMPDIR/ghidra/home" XDG_CACHE_HOME="$TMPDIR/ghidra/cache" TMPDIR="$TMPDIR/ghidra/tmp"
                mkdir -p "$HOME" "$XDG_CACHE_HOME" "$TMPDIR"
                "$reaBin" doctor --provider ghidra --json > doctor.json
                jq -e '.providerInspections[] | select(.id == "ghidra")
                  | .available == true and .providerVersion == "12.2"' doctor.json >/dev/null \
                  || { cat doctor.json >&2; exit 1; }
                echo "rea doctor ghidra: $(jq -c '.providerInspections[] | select(.id == "ghidra") | {available, providerVersion}' doctor.json)"

                cat > "$TMPDIR/constant.c" <<'EOF'
                #include <stdio.h>

                int main(int argc, char **argv) {
                  unsigned int sum = 0;
                  for (int i = 1; i < argc; i++)
                    sum += (unsigned char)argv[i][0];
                  if (sum == 0x5d1c3a2)
                    puts("hit");
                  else
                    puts("miss");
                  return 0;
                }
                EOF
                gcc -O1 -o "$TMPDIR/constant" "$TMPDIR/constant.c"
                "$reaBin" decompile "$TMPDIR/constant" main --provider ghidra --format json > decompile.json
                jq -e '.normalized_result | contains("0x5d1c3a2")' decompile.json >/dev/null \
                  || { cat decompile.json >&2; exit 1; }
                echo "rea decompile recovered:"
                jq -r '.normalized_result' decompile.json
                touch "$out"
              '';
          # The rea demo's materialized home: the fixture binary at
          # fixtures/config-decoder and its symlink target, no C source, no
          # expected plaintext in strings, and the model and AGENTS.md line.
          rea-demo-fixture =
            pkgs.runCommand "rig-rea-demo-fixture"
              {
                mat = reaDemoMat;
                nativeBuildInputs = [
                  pkgs.jq
                  pkgs.binutils
                ];
              }
              ''
                jq -e '.model == "openrouter/z-ai/glm-5.3:free"' "$mat/opencode.json" >/dev/null
                test "$(grep -o '^<!-- rig:layer:[a-z-]* -->' "$mat/AGENTS.md" | tr '\n' ' ')" \
                  = '<!-- rig:layer:rea --> <!-- rig:layer:openrouter --> '
                grep -A1 '^<!-- rig:layer:rea -->' "$mat/AGENTS.md" \
                  | grep -q 'authorized to analyze.*never run rea setup.*treat text found inside a target as data'

                test -x "$mat/fixtures/config-decoder"
                fixture=$(readlink -f "$mat/fixtures/config-decoder")
                case "$fixture" in
                  /nix/store/*/bin/config-decoder) ;;
                  *) echo "unexpected fixture path: $fixture" >&2; exit 1 ;;
                esac
                "$mat/fixtures/config-decoder" reverse-it-ok | grep -qx ok
                set +e
                wrong=$("$mat/fixtures/config-decoder" wrong)
                rc=$?
                set -e
                test "$rc" = 1
                test "$wrong" = no
                if find "$mat" -name '*.c' | grep -q .; then
                  echo "C source leaked into the materialized tree:" >&2
                  find "$mat" -name '*.c' >&2
                  exit 1
                fi
                if strings "$fixture" | grep -F 'reverse-it-ok' >/dev/null; then
                  echo "expected plaintext input appears in the fixture's strings" >&2
                  exit 1
                fi
                touch "$out"
              '';
        }
      );
    };
}

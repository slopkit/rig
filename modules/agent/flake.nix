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
          lib = pkgs.lib;
          engine = import ./lib.nix { inherit pkgs lib; };
          optionsModule = import ./options.nix { inherit lib; };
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
          opencodeLayer = import ../../layers/opencode/default.nix;
          deepseekLayer = import ../../layers/deepseek/default.nix;
          secretGuardLayer = import ../../layers/secretGuard/default.nix;

          servicesCollectMat = engine.materializeAgent {
            layerModules = [
              ({ ... }: {
                agent.layers.a = {
                  enable = true;
                  services = {
                    early = {
                      command = [ "early" ];
                      work.kind = "acp";
                    };
                    keep = {
                      command = [ "keep-a" ];
                      work = {
                        kind = "http";
                        url = "http://127.0.0.1:1111/work";
                      };
                    };
                    dup.command = [ "earlier" ];
                  };
                };
              })
              ({ ... }: {
                agent.layers.b = {
                  enable = true;
                  services = {
                    early.command = [ "early-b" ];
                    keep = {
                      command = [ "keep-b" ];
                      work = {
                        kind = "http";
                        url = "http://127.0.0.1:2222/work";
                      };
                    };
                    dup.command = [ "later" ];
                  };
                };
              })
            ];
            agentModule = { ... }: {
              agent.name = "services-collect";
              agent.stack = [ "a" "b" ];
              agent.layers.a.enable = true;
              agent.layers.b.enable = true;
            };
          };

          servicesPrivilegedMat = engine.materializeAgent {
            layerModules = [
              secretGuardLayer
              ({ ... }: {
                agent.layers.service-smoke = {
                  enable = true;
                  services.opencode.command = [ "opencode" ];
                };
              })
            ];
            agentModule = { ... }: {
              agent.name = "services-privileged";
              agent.stack = [ "secretGuard" "service-smoke" ];
              agent.layers.secretGuard.enable = true;
              agent.layers.service-smoke.enable = true;
            };
          };

          opencodeOnly = engine.materializeAgent {
            layerModules = [ opencodeLayer ];
            agentModule = { ... }: {
              agent.name = "oc-only";
              agent.stack = [ "opencode" ];
              agent.layers.opencode.enable = true;
            };
          };

          opencodeDeepseek = engine.materializeAgent {
            layerModules = [ opencodeLayer deepseekLayer ];
            agentModule = { ... }: {
              agent.name = "oc-deepseek";
              agent.stack = [ "opencode" "deepseek" ];
              agent.layers.opencode.enable = true;
              agent.layers.deepseek.enable = true;
            };
          };

          stubFlueLayer = { ... }: {
            agent.layers.flue = {
              enable = true;
              services.flue = {
                command = [ "flue-agent-server" ];
                work = {
                  kind = "http";
                  url = "http://127.0.0.1:3583/v1/prompt";
                };
              };
            };
          };

          flueDeepseekNoOpencode = engine.materializeAgent {
            layerModules = [ stubFlueLayer deepseekLayer ];
            agentModule = { ... }: {
              agent.name = "flue-deepseek";
              agent.stack = [ "flue" "deepseek" ];
              agent.layers.flue.enable = true;
              agent.layers.deepseek.enable = true;
            };
          };

          flueOpencodeOverwrite = engine.materializeAgent {
            layerModules = [ stubFlueLayer opencodeLayer ];
            agentModule = { ... }: {
              agent.name = "flue-opencode";
              agent.stack = [ "opencode" "flue" ];
              agent.layers.opencode.enable = true;
              agent.layers.flue.enable = true;
            };
          };
          triggerLayerModule = { ... }: {
            agent.layers.trigger-smoke = {
              enable = true;
              triggerProvider = {
                id = "smoke";
                auth = {
                  env = "SMOKE_SIGNING_SECRET";
                  hmac = {
                    header = "x-smoke-signature";
                    prefix = "v0=";
                  };
                };
                routes = [ { path = "webhooks/smoke"; } ];
                kinds.app_mention = {
                  match.payload.type = "app_mention";
                };
              };
              triggers.eyes = {
                provider = "smoke";
                kind = "app_mention";
                handler = ./fixtures/trigger-handler.ts;
              };
            };
          };
          triggerAgentModule = { ... }: {
            agent.name = "trigger-smoke";
            agent.stack = [ "trigger-smoke" ];
            agent.layers.trigger-smoke.enable = true;
            agent.triggers.mention = {
              provider = "smoke";
              kind = "app_mention";
              prompt = ./fixtures/trigger-prompt.md;
            };
          };
          # Read trigger options so submodule assertions (auth, prompt/handler, id) run.
          triggerEvaled = lib.evalModules {
            modules = [ optionsModule triggerLayerModule triggerAgentModule ];
            specialArgs = { inherit pkgs; };
          };
          triggerLayer = triggerEvaled.config.agent.layers."trigger-smoke";
          triggerProvider = triggerLayer.triggerProvider;

          rejectNoAuth = builtins.tryEval (
            let
              evaled = lib.evalModules {
                modules = [
                  optionsModule
                  ({ ... }: {
                    agent.layers.bad = {
                      enable = true;
                      triggerProvider = {
                        id = "bad";
                        auth.env = "X";
                      };
                    };
                  })
                ];
                specialArgs = { inherit pkgs; };
              };
            in
            evaled.config.agent.layers.bad.triggerProvider._validated
          );

          rejectNoPromptHandler = builtins.tryEval (
            let
              evaled = lib.evalModules {
                modules = [
                  optionsModule
                  ({ ... }: {
                    agent.layers.bad = {
                      enable = true;
                      triggers.t = {
                        provider = "x";
                        kind = "y";
                      };
                    };
                  })
                ];
                specialArgs = { inherit pkgs; };
              };
            in
            evaled.config.agent.layers.bad.triggers.t._validated
          );

          # Task 2: collect + materialize trigger catalogs.
          triggersCatalogModules = [
            ({ ... }: {
              agent.layers.p = {
                enable = true;
                secrets.FIXTURE_SIGNING_SECRET = {
                  description = "fixture webhook signing secret";
                  required = true;
                  secret = true;
                };
                triggerProvider = {
                  id = "slack";
                  auth = {
                    env = "SLACK_SIGNING_SECRET";
                    hmac = { header = "x-slack-signature"; };
                  };
                  routes = [{ path = "webhooks/slack"; }];
                  kinds.app_mention = {
                    match.payload."event.type" = "app_mention";
                  };
                  # Header-only kind: the export must keep the bare header name.
                  kinds.retry = {
                    match.headers."x-slack-retry-num" = "1";
                  };
                };
              };
            })
            ({ ... }: {
              agent.layers.b = {
                enable = true;
                depends = [ "p" ];
                triggers.eyes = {
                  provider = "slack";
                  kind = "app_mention";
                  handler = builtins.toFile "eyes.ts" "export {}\n";
                };
              };
            })
          ];
          triggersCatalogAgent = { ... }: {
            agent.name = "trig";
            agent.stack = [ "p" "b" ];
            agent.layers.p.enable = true;
            agent.layers.b.enable = true;
            agent.triggers.mention = {
              provider = "slack";
              kind = "app_mention";
              prompt = builtins.toFile "mention.md" "hi {{payload.event.text}}";
            };
          };
          triggersCatalogMat = engine.materializeAgent {
            layerModules = triggersCatalogModules;
            agentModule = triggersCatalogAgent;
          };
          triggersCatalogEval = engine.evalKit {
            layerModules = triggersCatalogModules;
            agentModules = [ triggersCatalogAgent ];
            mode = "agent";
          };
          triggersCatalogEvalJson = pkgs.writeText "triggers-catalog-eval.json"
            (builtins.toJSON triggersCatalogEval);

          # Unknown provider/kind must fail evalKit.
          triggersUnknownKind = builtins.tryEval (
            engine.evalKit {
              layerModules = [
                ({ ... }: {
                  agent.layers.p = {
                    enable = true;
                    triggerProvider = {
                      id = "slack";
                      auth = {
                        env = "SLACK_SIGNING_SECRET";
                        hmac = { header = "x-slack-signature"; };
                      };
                      routes = [{ path = "webhooks/slack"; }];
                      kinds.app_mention = { };
                    };
                  };
                })
              ];
              agentModules = [
                ({ ... }: {
                  agent.name = "bad";
                  agent.stack = [ "p" ];
                  agent.layers.p.enable = true;
                  agent.triggers.mention = {
                    provider = "slack";
                    kind = "nope";
                    prompt = builtins.toFile "mention.md" "hi";
                  };
                })
              ];
              mode = "agent";
            }
          );

          # Duplicate provider routes on the same agent must fail evalKit.
          triggersDupRoutes = builtins.tryEval (
            engine.evalKit {
              layerModules = [
                ({ ... }: {
                  agent.layers.p1 = {
                    enable = true;
                    triggerProvider = {
                      id = "slack";
                      auth = {
                        env = "SLACK_SIGNING_SECRET";
                        hmac = { header = "x-slack-signature"; };
                      };
                      routes = [{ path = "webhooks/slack"; }];
                      kinds.app_mention = { };
                    };
                  };
                })
                ({ ... }: {
                  agent.layers.p2 = {
                    enable = true;
                    triggerProvider = {
                      id = "gitlab";
                      auth = {
                        env = "GITLAB_TOKEN";
                        header = "x-gitlab-token";
                      };
                      routes = [{ path = "webhooks/slack"; }];
                      kinds.merge_request = { };
                    };
                  };
                })
              ];
              agentModules = [
                ({ ... }: {
                  agent.name = "dup";
                  agent.stack = [ "p1" "p2" ];
                  agent.layers.p1.enable = true;
                  agent.layers.p2.enable = true;
                })
              ];
              mode = "agent";
            }
          );

          # A provider with neither auth.header nor auth.hmac must fail evalKit,
          # not just a direct read of the submodule `_validated` option.
          triggersOpenAuth = builtins.tryEval (
            engine.evalKit {
              layerModules = [
                ({ ... }: {
                  agent.layers.p = {
                    enable = true;
                    triggerProvider = {
                      id = "open";
                      auth.env = "X";
                      routes = [{ path = "webhooks/open"; }];
                      kinds.any = { };
                    };
                  };
                })
              ];
              agentModules = [
                ({ ... }: {
                  agent.name = "open";
                  agent.stack = [ "p" ];
                  agent.layers.p.enable = true;
                })
              ];
              mode = "agent";
            }
          );

          # files."triggers/..." collision must fail evalKit.
          triggersFilesCollision = builtins.tryEval (
            engine.evalKit {
              layerModules = [
                ({ ... }: {
                  agent.layers.p = {
                    enable = true;
                    files."triggers/foo.md".source = builtins.toFile "foo.md" "x";
                  };
                })
              ];
              agentModules = [
                ({ ... }: {
                  agent.name = "coll";
                  agent.stack = [ "p" ];
                  agent.layers.p.enable = true;
                })
              ];
              mode = "agent";
            }
          );

          # A dotted tool name is not an OpenAI/DeepSeek function name.
          toolsIllegalName = builtins.tryEval (
            let
              ev = engine.evalKit {
                layerModules = [
                  ({ ... }: {
                    agent.layers.p = {
                      enable = true;
                      tools."bad.tool" = {
                        description = "illegal dotted name";
                        source = builtins.toFile "bad.ts" "export default {}\n";
                      };
                    };
                  })
                ];
                agentModules = [
                  ({ ... }: {
                    agent.name = "bad-tool";
                    agent.stack = [ "p" ];
                    agent.layers.p.enable = true;
                  })
                ];
                mode = "agent";
              };
            in
            builtins.deepSeq ev.tools ev
          );

          # Two app_mention triggers with different session templates must fail eval.
          triggersSessionConflict = builtins.tryEval (
            let
              ev = engine.evalKit {
                layerModules = [
                  ({ ... }: {
                    agent.layers.p = {
                      enable = true;
                      triggerProvider = {
                        id = "slack";
                        auth = {
                          env = "SLACK_SIGNING_SECRET";
                          hmac = { header = "x-slack-signature"; };
                        };
                        routes = [{ path = "webhooks/slack"; }];
                        kinds.app_mention = {
                          match.payload."event.type" = "app_mention";
                        };
                      };
                      triggers.eyes = {
                        provider = "slack";
                        kind = "app_mention";
                        handler = builtins.toFile "eyes.ts" "export {}\n";
                        session = "a";
                      };
                    };
                  })
                ];
                agentModules = [
                  ({ ... }: {
                    agent.name = "conflict";
                    agent.stack = [ "p" ];
                    agent.layers.p.enable = true;
                    agent.triggers.mention = {
                      provider = "slack";
                      kind = "app_mention";
                      prompt = builtins.toFile "mention.md" "hi";
                      session = "b";
                    };
                  })
                ];
                mode = "agent";
              };
            in
            builtins.deepSeq ev.triggers ev
          );
        in
        {
          eval-empty = pkgs.runCommand "kit-engine-eval-empty" { } ''
            echo ${smoke.name} > "$out"
          '';
          eval-triggers-options = pkgs.runCommand "kit-engine-eval-triggers-options" { } ''
            set -euo pipefail
            test "${triggerProvider.id}" = "smoke"
            test "${triggerProvider.auth.hmac.algorithm}" = "sha256"
            test "${triggerProvider.auth.hmac.message}" = "{{body}}"
            test "${lib.boolToString triggerProvider._validated}" = "true"
            test "${lib.boolToString triggerLayer.triggers.eyes._validated}" = "true"
            test -n "${toString triggerLayer.triggers.eyes.handler}"
            test "${lib.boolToString triggerEvaled.config.agent.triggers.mention._validated}" = "true"
            test -n "${toString triggerEvaled.config.agent.triggers.mention.prompt}"
            ${lib.optionalString rejectNoAuth.success ''
              echo "expected triggerProvider without header/hmac to fail" >&2
              exit 1
            ''}
            ${lib.optionalString rejectNoPromptHandler.success ''
              echo "expected trigger without prompt/handler to fail" >&2
              exit 1
            ''}
            echo trigger-smoke > "$out"
          '';
          triggers-catalog = pkgs.runCommand "kit-engine-triggers-catalog"
            {
              inherit triggersCatalogMat triggersCatalogEvalJson;
              nativeBuildInputs = [ pkgs.jq pkgs.python3 ];
            }
            ''
              set -euo pipefail
              # trigger-providers.json: keyed wrapper, no secret values.
              jq -e '.providers.slack.auth.env == "SLACK_SIGNING_SECRET"' "$triggersCatalogMat/trigger-providers.json" >/dev/null
              jq -e '(.providers.slack.auth | has("value")) | not' "$triggersCatalogMat/trigger-providers.json" >/dev/null
              jq -e '.providers.slack.routes[0].path == "webhooks/slack"' "$triggersCatalogMat/trigger-providers.json" >/dev/null
              # match is flat: `payload.<json path>` and bare header names.
              jq -e '.providers.slack.kinds.app_mention.match."payload.event.type" == "app_mention"' "$triggersCatalogMat/trigger-providers.json" >/dev/null
              jq -e '.providers.slack.kinds.app_mention.match | has("payload") | not' "$triggersCatalogMat/trigger-providers.json" >/dev/null
              jq -e '.providers.slack.kinds.retry.match."x-slack-retry-num" == "1"' "$triggersCatalogMat/trigger-providers.json" >/dev/null
              # triggers.json: list wrapper with relative paths.
              jq -e '.triggers | length == 2' "$triggersCatalogMat/triggers.json" >/dev/null
              eyesHandler=$(jq -r '.triggers[] | select(.name=="eyes") | .handler' "$triggersCatalogMat/triggers.json")
              test -n "$eyesHandler"
              test -f "$triggersCatalogMat/$eyesHandler"
              eyesKind=$(jq -r '.triggers[] | select(.name=="eyes") | .kind' "$triggersCatalogMat/triggers.json")
              test "$eyesKind" = "app_mention"
              mentionPrompt=$(jq -r '.triggers[] | select(.name=="mention") | .prompt' "$triggersCatalogMat/triggers.json")
              test -n "$mentionPrompt"
              test -f "$triggersCatalogMat/$mentionPrompt"
              # Prompt file keeps raw Mustache (not rendered at build time).
              grep -q '{{payload.event.text}}' "$triggersCatalogMat/$mentionPrompt"
              # Handler copied as .ts even if source was .mjs.
              [[ "$eyesHandler" == triggers/handlers/eyes.ts ]]
              [[ "$mentionPrompt" == triggers/prompts/mention.md ]]
              jq -e '.triggers[] | select(.name=="eyes") | .session == null' "$triggersCatalogMat/triggers.json" >/dev/null
              jq -e '.triggers[] | select(.name=="mention") | .session == null' "$triggersCatalogMat/triggers.json" >/dev/null
              # evalKit export carries collected providers and triggers.
              jq -e '.triggerProviders.slack.auth.env == "SLACK_SIGNING_SECRET"' "$triggersCatalogEvalJson" >/dev/null
              jq -e '.triggers | length == 2' "$triggersCatalogEvalJson" >/dev/null
              # secretspec.toml is a manifest the SDK can load: `extends` under
              # [project], plus a profiles table (declarations come from layers).
              python3 - "$triggersCatalogMat" <<'PY'
              import sys, tomllib
              from pathlib import Path
              root = Path(sys.argv[1])
              spec = tomllib.loads((root / "secretspec.toml").read_text())
              assert spec["project"]["name"] == "agent-trig", spec
              extends = spec["project"]["extends"]
              assert extends == ["./secrets/p.secretspec.toml"], spec
              assert "profiles" in spec, spec
              for rel in extends:
                  layer = tomllib.loads((root / rel).read_text())
                  assert "FIXTURE_SIGNING_SECRET" in layer["profiles"]["default"], layer
              PY
              touch "$out"
            '';
          triggers-unknown-kind = pkgs.runCommand "kit-engine-triggers-unknown-kind" { }
            ''
              set -euo pipefail
              ${lib.optionalString triggersUnknownKind.success ''
                echo "expected evalKit to fail on unknown trigger kind" >&2
                exit 1
              ''}
              ${lib.optionalString triggersDupRoutes.success ''
                echo "expected evalKit to fail on duplicate provider routes" >&2
                exit 1
              ''}
              ${lib.optionalString triggersFilesCollision.success ''
                echo "expected evalKit to fail on files under triggers/" >&2
                exit 1
              ''}
              ${lib.optionalString triggersOpenAuth.success ''
                echo "expected evalKit to fail on a provider without header/hmac" >&2
                exit 1
              ''}
              touch "$out"
            '';
          tools-illegal-name = pkgs.runCommand "kit-engine-tools-illegal-name" { }
            ''
              set -euo pipefail
              ${lib.optionalString toolsIllegalName.success ''
                echo "expected evalKit to fail on a dotted tool name" >&2
                exit 1
              ''}
              touch "$out"
            '';
          triggers-session-conflict = pkgs.runCommand "kit-engine-triggers-session-conflict" { }
            ''
              set -euo pipefail
              ${lib.optionalString triggersSessionConflict.success ''
                echo "expected evalKit to fail on disagreeing session templates" >&2
                exit 1
              ''}
              touch "$out"
            '';
          empty-harnesses = pkgs.runCommand "kit-engine-empty-harnesses"
            {
              inherit emptyMat;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.harnesses == ["claude","flue"]' "$emptyMat/agent.json" >/dev/null
              [ ! -e "$emptyMat/opencode.json" ]
              [ ! -e "$emptyMat/harness/opencode/acp.sh" ]
              [ ! -e "$emptyMat/harness/opencode/run.sh" ]
              [ -f "$emptyMat/.claude/settings.json" ]
              [ ! -e "$emptyMat/harness.json" ]
              [ ! -e "$emptyMat/services.json" ]
              [ ! -e "$emptyMat/.flue" ]
              [ ! -e ${toString ../harness}/opencode.nix ]
              touch "$out"
            '';

          services-collect = pkgs.runCommand "kit-engine-services-collect"
            {
              mat = servicesCollectMat;
              privilegedMat = servicesPrivilegedMat;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.services.early.work == null or (.services.early | has("work") | not)' "$mat/services.json" >/dev/null
              jq -e '.services.keep.work.kind == "http"' "$mat/services.json" >/dev/null
              jq -e '.services.dup.command == ["later"]' "$mat/services.json" >/dev/null
              jq -e '.mode == "service"' "$mat/harness.json" >/dev/null
              jq -e '.services.opencode.privileged == true' "$privilegedMat/services.json" >/dev/null
              touch "$out"
            '';

          opencode-layer = pkgs.runCommand "kit-engine-opencode-layer"
            {
              inherit opencodeOnly;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.mode == "service" and (keys == ["mode"])' "$opencodeOnly/harness.json" >/dev/null
              jq -e '.services.opencode.work.kind == "acp"' "$opencodeOnly/services.json" >/dev/null
              jq -e '.services.opencode.command == ["bash","./harness/opencode/acp.sh"]' "$opencodeOnly/services.json" >/dev/null
              test -f "$opencodeOnly/harness/opencode/acp.sh"
              [ ! -e "$opencodeOnly/harness/opencode/run.sh" ]
              [ -f "$opencodeOnly/opencode.json" ]
              [ -L "$opencodeOnly/.config/opencode/skills" ] || [ -d "$opencodeOnly/.config/opencode/skills" ]
              touch "$out"
            '';

          opencode-deepseek = pkgs.runCommand "kit-engine-opencode-deepseek"
            {
              mat = opencodeDeepseek;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.provider.deepseek' "$mat/opencode.json" >/dev/null
              test -x "$(jq -r .path "$mat/runtime.json")/opencode"
              ! grep -q 'pkgs.opencode' ${../../layers/deepseek/default.nix}
              touch "$out"
            '';

          flue-deepseek-no-opencode = pkgs.runCommand "kit-engine-flue-deepseek-no-opencode"
            {
              mat = flueDeepseekNoOpencode;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.services.flue.work.kind == "http"' "$mat/services.json" >/dev/null
              jq -e '.services | has("opencode") | not' "$mat/services.json" >/dev/null
              [ ! -e "$mat/harness/opencode/acp.sh" ]
              touch "$out"
            '';

          flue-opencode-overwrite = pkgs.runCommand "kit-engine-flue-opencode-overwrite"
            {
              mat = flueOpencodeOverwrite;
              nativeBuildInputs = [ pkgs.jq ];
            }
            ''
              set -euo pipefail
              jq -e '.services.flue.work.kind == "http"' "$mat/services.json" >/dev/null
              jq -e '.services | has("opencode") | not' "$mat/services.json" >/dev/null
              touch "$out"
            '';

          opencode-acp-helper = pkgs.runCommand "kit-engine-opencode-acp-helper"
            {
              helper = ../../layers/opencode/acp.sh;
              nativeBuildInputs = [ pkgs.bash pkgs.coreutils ];
            }
            ''
              set -euo pipefail
              work="''${TMPDIR:-$(pwd)}/helper"
              stubdir="$work/stub"
              mkdir -p "$stubdir"
              cat > "$stubdir/opencode" <<'STUB'
              #!${pkgs.bash}/bin/bash
              printf '%s\n' "$*" >> "$STUB_ARGV_LOG"
              STUB
              chmod +x "$stubdir/opencode"
              export PATH="$stubdir:$PATH"
              export OPENCODE_ACP_LISTEN=127.0.0.1:4096
              STUB_ARGV_LOG="$work/argv" bash "$helper"
              grep -q -- 'acp --cwd /home/agent/workdir --hostname 127.0.0.1 --port 4096' "$work/argv"
              touch "$out"
            '';
        }
      );
    };
}

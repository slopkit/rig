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

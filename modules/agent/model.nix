# Portable model / provider declarations. Harness modules map these into
# vendor config (OpenCode provider JSON, etc.). Not harness-specific files.
{ lib, ... }:
{
  options = {
    default = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Default model id (usually provider/model), portable across harnesses.";
    };

    effort = lib.mkOption {
      type = lib.types.nullOr (
        lib.types.enum [
          "minimal"
          "low"
          "medium"
          "high"
          "xhigh"
          "max"
        ]
      );
      default = null;
      description = ''
        Reasoning effort of the default model. Unset leaves the model's own
        default. The model must offer the level: OpenCode fails the turn when
        it does not. Flue ignores it.
      '';
    };

    cacheLifetime = lib.mkOption {
      type = lib.types.nullOr (
        lib.types.enum [
          "5m"
          "1h"
        ]
      );
      default = null;
      description = ''
        How long a provider keeps a cached prompt prefix after its last use.
        Applies to providers that let the request choose, which is kind
        `anthropic` (a `1h` write costs more than a `5m` one). Unset leaves
        the harness's own default. Flue ignores it.
      '';
    };

    providers = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule (
          { name, ... }: {
            options = {
              name = lib.mkOption {
                type = lib.types.str;
                default = name;
                description = "Human-readable provider name.";
              };
              kind = lib.mkOption {
                type = lib.types.enum [
                  "openai-compatible"
                  "anthropic"
                ];
                default = "openai-compatible";
                description = "Wire protocol; harnesses map this to vendor fields. `anthropic` is the Messages API, which harnesses speak through their built-in provider.";
              };
              baseURL = lib.mkOption {
                type = lib.types.nullOr lib.types.str;
                default = null;
              };
              apiKeyEnv = lib.mkOption {
                type = lib.types.nullOr lib.types.str;
                default = null;
                description = "Environment variable holding the API key (not the secret itself).";
              };
              models = lib.mkOption {
                type = lib.types.attrsOf (
                  lib.types.submodule {
                    options.name = lib.mkOption {
                      type = lib.types.str;
                      description = "Display name for this model id.";
                    };
                    options.contextWindow = lib.mkOption {
                      type = lib.types.nullOr lib.types.ints.positive;
                      default = null;
                      description = ''
                        Context window in tokens. Unset takes the entry for
                        `<provider id>/<model id>` in model-windows.json; with no entry
                        the window is unknown: Flue cannot compact on a threshold and
                        the chat's Context pane shows no usage for this model.
                      '';
                    };
                  }
                );
                default = { };
              };
            };
          }
        )
      );
      default = { };
      description = "Named providers contributed by this layer (later compose entries override the same id).";
    };
  };
}

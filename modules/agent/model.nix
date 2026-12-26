# Portable model / provider declarations. Harness modules map these into
# vendor config (OpenCode provider JSON, etc.). Not harness-specific files.
{ lib, ... }:
let
  # USD per million tokens. Base prices default to 0; a peak price left
  # unset keeps the base one.
  rate =
    what: peak:
    lib.mkOption {
      type = if peak then lib.types.nullOr lib.types.number else lib.types.number;
      default = if peak then null else 0;
      description = "USD per million ${what} tokens${lib.optionalString peak " in the peak hours; unset keeps the base price"}.";
    };
  rates = peak: {
    input = rate "uncached input" peak;
    output = rate "output" peak;
    cacheRead = rate "cache-hit input" peak;
    cacheWrite = rate "cache-write input" peak;
  };
in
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
                    options.cost = lib.mkOption {
                      type = lib.types.nullOr (
                        lib.types.submodule {
                          options = (rates false) // {
                            peak = lib.mkOption {
                              type = lib.types.nullOr (
                                lib.types.submodule {
                                  options = (rates true) // {
                                    hours = lib.mkOption {
                                      type = lib.types.listOf (
                                        lib.types.strMatching "([01][0-9]|2[0-3]):[0-5][0-9]-([01][0-9]|2[0-4]):[0-5][0-9]"
                                      );
                                      description = "UTC ranges, `HH:MM-HH:MM`, end exclusive.";
                                    };
                                    days = lib.mkOption {
                                      type = lib.types.listOf (lib.types.ints.between 0 6);
                                      default = [
                                        1
                                        2
                                        3
                                        4
                                        5
                                      ];
                                      description = "UTC weekdays the peak applies on, 0 = Sunday. Default Monday to Friday.";
                                    };
                                  };
                                }
                              );
                              default = null;
                              description = "Higher prices for some UTC hours, e.g. DeepSeek's 01:00-04:00 and 06:00-10:00 on weekdays.";
                            };
                          };
                        }
                      );
                      default = null;
                      description = ''
                        Price in USD per million tokens. Flue records each call's
                        cost from it; unset records 0.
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

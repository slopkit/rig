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

    providers = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule ({ name, ... }: {
        options = {
          name = lib.mkOption {
            type = lib.types.str;
            default = name;
            description = "Human-readable provider name.";
          };
          kind = lib.mkOption {
            type = lib.types.enum [ "openai-compatible" ];
            default = "openai-compatible";
            description = "Wire protocol; harnesses map this to vendor fields.";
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
            type = lib.types.attrsOf (lib.types.submodule {
              options.name = lib.mkOption {
                type = lib.types.str;
                description = "Display name for this model id.";
              };
            });
            default = { };
          };
        };
      }));
      default = { };
      description = "Named providers contributed by this layer (later compose entries override the same id).";
    };
  };
}

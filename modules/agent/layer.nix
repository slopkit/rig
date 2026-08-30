# Layer submodule — one composable agent capability pack.
{ lib }:
{ name, config, ... }:
{
  options = {
    enable = lib.mkEnableOption "agent layer '${name}'";

    description = lib.mkOption {
      type = lib.types.str;
      default = "";
      description = "Human-readable description of this layer.";
    };

    skills = lib.mkOption {
      type = lib.types.listOf (lib.types.submodule ({ ... }: {
        options = {
          name = lib.mkOption {
            type = lib.types.str;
            description = "Skill directory / display name.";
          };
          path = lib.mkOption {
            type = lib.types.path;
            description = "Path to a SKILL.md file or skill directory.";
          };
        };
      }));
      default = [ ];
      description = "Skills contributed by this layer.";
    };

    mcp = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule ({ ... }: {
        options = {
          command = lib.mkOption {
            type = lib.types.str;
            description = "Executable that speaks MCP over stdio.";
          };
          args = lib.mkOption {
            type = lib.types.listOf lib.types.str;
            default = [ ];
            description = "Arguments passed to the MCP command.";
          };
          secretsScope = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
            description = "SecretSpec scope to inject when launching this MCP.";
          };
          env = lib.mkOption {
            type = lib.types.attrsOf lib.types.str;
            default = { };
            description = "Non-secret environment variables for the MCP process.";
          };
          description = lib.mkOption {
            type = lib.types.str;
            default = "";
          };
        };
      }));
      default = { };
      description = "MCP servers contributed by this layer (run as devenv processes).";
    };

    secretspec = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "Path to this layer's secretspec.toml fragment (for extends).";
    };

    # Extra devenv configuration applied when the layer is enabled.
    module = lib.mkOption {
      type = lib.types.deferredModule;
      default = { };
      description = "Additional devenv module merged when this layer is enabled.";
    };
  };
}

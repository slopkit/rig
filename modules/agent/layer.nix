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

    depends = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Layer names that must be enabled/ordered before this layer.";
    };

    skills = lib.mkOption {
      type = lib.types.listOf (lib.types.submodule ({ ... }: {
        options = {
          name = lib.mkOption {
            type = lib.types.str;
            description = "Skill directory / display name under .agent/skills/.";
          };
          path = lib.mkOption {
            type = lib.types.nullOr lib.types.path;
            default = null;
            description = "Local path to SKILL.md or skill directory (preferred when vendored in-layer).";
          };
          repo = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
            description = "GitHub repo (owner/repo or https://github.com/owner/repo). Built via pkgs.fetchFromGitHub.";
          };
          skill = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
            description = "Optional subdir inside the repo (skills/<name> or <name>).";
          };
          rev = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
            description = "Git revision (commit SHA or tag). Required when repo is set.";
          };
          hash = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
            description = "SRI hash for fetchFromGitHub (e.g. sha256-…). Required when repo is set.";
          };
        };
      }));
      default = [ ];
      description = "Skills contributed by this layer (local path, or pinned GitHub repo).";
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
          };
          secretsScope = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
          };
          env = lib.mkOption {
            type = lib.types.attrsOf lib.types.str;
            default = { };
          };
          description = lib.mkOption {
            type = lib.types.str;
            default = "";
          };
        };
      }));
      default = { };
    };

    secretspec = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
    };

    sandbox = {
      network.allow = lib.mkOption {
        type = lib.types.listOf (lib.types.attrsOf lib.types.str);
        default = [ ];
        description = "Egress allows: attrs with domain, ip, or cidr keys. Default deny.";
      };
      network.deny = lib.mkOption {
        type = lib.types.listOf (lib.types.attrsOf lib.types.str);
        default = [ ];
        description = "Egress denies (apply after allows; later layers win on same selector).";
      };
      fs.writeAllow = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Filesystem write allow prefixes/globs. Default deny.";
      };
      fs.writeDeny = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Filesystem write denies (later layers win on same path).";
      };
    };

    files = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule ({ ... }: {
        options = {
          source = lib.mkOption {
            type = lib.types.path;
            description = "Source file content path.";
          };
          mergeable = lib.mkOption {
            type = lib.types.bool;
            default = false;
            description = "If true, concatenate with other layers (e.g. AGENTS.md).";
          };
        };
      }));
      default = { };
      description = "Files to materialize; non-mergeable path conflicts error unless identical.";
    };

    hooks = lib.mkOption {
      type = lib.types.listOf (lib.types.submodule ({ ... }: {
        options = {
          id = lib.mkOption {
            type = lib.types.str;
            description = "Portable hook id (session.start, tool.before, …).";
          };
          command = lib.mkOption {
            type = lib.types.str;
            description = "Shell command to run for this hook.";
          };
        };
      }));
      default = [ ];
      description = "Portable hooks materialized per harness (v1: OpenCode).";
    };

    shell = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = ''
        Absolute path to the interactive shell for `kit attach` PTY.
        Later layers in the stack override earlier ones. Materialized to
        `.agent/runtime.json` for the runtime supervisor.
      '';
    };

    packages = lib.mkOption {
      type = lib.types.listOf lib.types.package;
      default = [ ];
      description = ''
        Nix packages contributed to the devenv shell when this layer is enabled.
        Collected in modules/agent (not via conditional imports — that causes
        infinite recursion with config-dependent imports).
      '';
    };

    scripts = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule ({ ... }: {
        options.exec = lib.mkOption {
          type = lib.types.str;
          description = "Script body for devenv scripts.<name>.exec";
        };
      }));
      default = { };
      description = "devenv scripts contributed when this layer is enabled.";
    };

    module = lib.mkOption {
      type = lib.types.deferredModule;
      default = { };
      description = ''
        Escape hatch: extra devenv module. Not auto-imported (would recurse on
        config). Prefer `packages` / `scripts` / first-class options.
      '';
    };
  };
}

# Native skill entity — declared on layers, collected onto the agent, installed
# by every harness module (see modules/harness/).
{ lib, ... }:
{
  options = {
    name = lib.mkOption {
      type = lib.types.str;
      description = "Skill directory / display name under skills/<name>/.";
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
}

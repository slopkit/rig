{ pkgs, lib, config, ... }:
{
  # Agentfile core + layer catalogs (not yet enabled).
  imports = [
    ./modules/agent
    ./layers/base
    ./layers/gitlab
    ./layers/github
  ];

  packages = [
    pkgs.git
    pkgs.nodejs_22
  ];

  # Default agent identity when no profile selects a composition.
  agent = {
    name = lib.mkDefault "scratch";
    description = lib.mkDefault "Empty stack — activate a profile (devops, gitlab, github) or enable layers.";
    stack = lib.mkDefault [ ];
  };

  # Profiles = Docker-like layer activation / agent compositions.
  #   devenv --profile devops shell
  #   devenv --profile gitlab --profile github up
  profiles = {
    base.module = {
      agent.layers.base.enable = true;
      agent.stack = [ "base" ];
      agent.name = "base";
    };

    gitlab.module = {
      agent.layers.base.enable = true;
      agent.layers.gitlab.enable = true;
      agent.stack = [ "base" "gitlab" ];
      agent.name = "gitlab";
    };

    github.module = {
      agent.layers.base.enable = true;
      agent.layers.github.enable = true;
      agent.stack = [ "base" "github" ];
      agent.name = "github";
    };

    # Full composed agent (extends layer profiles).
    devops = {
      extends = [ "base" "gitlab" "github" ];
      module = {
        imports = [ ./agents/devops ];
      };
    };

    gitlab-only.module = {
      imports = [ ./agents/gitlab-only ];
    };
  };

  scripts.agentfile.exec = ''
    exec bun run ${./kit/src/index.ts} "$@"
  '';
  scripts.kit.exec = ''
    exec bun run ${./kit/src/index.ts} "$@"
  '';

  enterShell = ''
    export AGENTFILE_ROOT="$PWD"
    if [ -f agents/devops/secretspec.toml ] && [ ! -f secretspec.toml ]; then
      # Convenience symlink for secretspec CLI at repo root when missing.
      true
    fi
  '';
}

{ pkgs, lib, config, ... }:
{
  # Agentfile core + layer catalogs (define agent.layers.*; packages applied when enabled).
  imports = [
    ./modules/agent
    ./layers/base
    ./layers/shell
    ./layers/shell/devenv.nix
    ./layers/git
    ./layers/git-ssh
    ./layers/gitlab
    ./layers/github
    ./layers/github-skill
    ./layers/unslop
    ./layers/deepseek
  ];

  packages = [
    pkgs.git
    pkgs.nodejs_22
    pkgs.bun
  ];

  # Default agent identity when no profile selects a composition.
  agent = {
    name = lib.mkDefault "scratch";
    description = lib.mkDefault "Empty stack — activate a profile (devops, gitlab, github) or enable layers.";
    stack = lib.mkDefault [ ];
  };

  # Profiles = Docker-like layer activation / agent compositions.
  # Profiles select a host devenv shell; `kit shell` enters a runtime session root.
  #   devenv --profile devops shell
  #   kit devenv unslop-sample
  profiles = {
    base.module = {
      agent.layers.base.enable = true;
      agent.stack = [ "base" ];
      agent.name = "base";
    };

    shell.module = {
      agent.layers.base.enable = true;
      agent.layers.shell.enable = true;
      agent.stack = [ "base" "shell" ];
      agent.name = "shell";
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

    unslop-sample.module = {
      imports = [ ./agents/unslop-sample ];
    };

    # Alias for shorter `kit devenv unslop`
    unslop = {
      extends = [ "unslop-sample" ];
    };
  };

  # `kit` on PATH → same as `bun run kit -- …` (forwards argv).
  scripts.kit.exec = ''
    exec bun run ${./kit/src/index.ts} "$@"
  '';
  scripts.agentfile.exec = ''
    exec bun run ${./kit/src/index.ts} "$@"
  '';

  enterShell = ''
    export KIT_ROOT="$PWD"
    export AGENTFILE_ROOT="$PWD"
    # Shell alias for interactive use (scripts.kit covers non-interactive PATH).
    alias kit='bun run kit --'
  '';
}

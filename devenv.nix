{ pkgs, lib, config, ... }:
{
  # Project devenv: monorepo DX only (Bun, git, kit CLI).
  # Layer catalogs are imported so profiles can enable them — none are on by default.
  # Agents are selected with `--profile` / `kit devenv <profile>`, not bare `devenv shell`.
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

  # No agent composition at the project root.
  agent = {
    name = lib.mkDefault "scratch";
    description = lib.mkDefault "Project devenv (no agent layers). Use --profile or kit devenv <name>.";
    stack = lib.mkDefault [ ];
  };

  # Profiles = agent compositions for host devenv (packages/languages on PATH).
  # Session roots use `kit shell <session>` instead.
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

    unslop = {
      extends = [ "unslop-sample" ];
    };
  };

  # `kit` on PATH → same as `bun run kit -- …`
  scripts.kit.exec = ''
    exec bun run ${./kit/src/index.ts} "$@"
  '';
  scripts.agentfile.exec = ''
    exec bun run ${./kit/src/index.ts} "$@"
  '';

  enterShell = ''
    export KIT_ROOT="$PWD"
    export AGENTFILE_ROOT="$PWD"
    alias kit='bun run kit --'
  '';
}

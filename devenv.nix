{ pkgs, lib, ... }:
let
  # Agent host-devenv only — never imported by the project root shell.
  agentImports = [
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
in
{
  # Project devenv: monorepo DX only (Bun, git, kit CLI).
  # No agent modules or layers here — those load via --profile / kit devenv <name>.
  packages = [
    pkgs.git
    pkgs.nodejs_22
    pkgs.bun
    pkgs.direnv
  ];

  # Profiles = agent compositions for host devenv (layer packages on PATH).
  # Session roots use `kit shell <session>` instead.
  #   devenv --profile devops shell
  #   kit devenv unslop-sample
  profiles = {
    base.module = {
      imports = agentImports;
      agent.layers.base.enable = true;
      agent.stack = [ "base" ];
      agent.name = "base";
    };

    shell.module = {
      imports = agentImports;
      agent.layers.base.enable = true;
      agent.layers.shell.enable = true;
      agent.stack = [ "base" "shell" ];
      agent.name = "shell";
    };

    gitlab.module = {
      imports = agentImports;
      agent.layers.base.enable = true;
      agent.layers.gitlab.enable = true;
      agent.stack = [ "base" "gitlab" ];
      agent.name = "gitlab";
    };

    github.module = {
      imports = agentImports;
      agent.layers.base.enable = true;
      agent.layers.github.enable = true;
      agent.stack = [ "base" "github" ];
      agent.name = "github";
    };

    devops = {
      extends = [ "base" "gitlab" "github" ];
      module = {
        imports = agentImports ++ [ ./agents/devops ];
      };
    };

    gitlab-only.module = {
      imports = agentImports ++ [ ./agents/gitlab-only ];
    };

    unslop-sample.module = {
      imports = agentImports ++ [ ./agents/unslop-sample ];
    };

    unslop = {
      extends = [ "unslop-sample" ];
    };

    github-skill-demo.module = {
      imports = agentImports ++ [ ./agents/github-skill-demo ];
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

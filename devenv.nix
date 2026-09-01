{ pkgs, ... }:
{
  # Project devenv: monorepo DX only (Bun, git, kit CLI).
  # Agent environments come from compose + session roots (`kit compose`, `kit shell`),
  # not devenv profiles.
  packages = [
    pkgs.git
    pkgs.nodejs_22
    pkgs.bun
    pkgs.direnv
  ];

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

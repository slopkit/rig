{ pkgs, ... }:
{
  # Project devenv: monorepo DX only (Bun, git, kit CLI).
  # ADR: docs/superpowers/specs/2026-09-01-root-devenv-dx-only-adr.md
  # Agent environments: kit compose + kit shell / attach — not devenv profiles.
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

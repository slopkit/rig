{ pkgs, lib, ... }:
let
  # Pin to the Bun this repo is developed against (Cloud Agent / local: 1.4.0).
  # devenv-nixpkgs rolling still ships 1.3.13; override the official release zips.
  bunVersion = "1.4.0";
  bunSources = {
    "aarch64-darwin" = pkgs.fetchurl {
      url = "https://github.com/oven-sh/bun/releases/download/bun-v${bunVersion}/bun-darwin-aarch64.zip";
      hash = "sha256-xmnpf2Fk4cluBwF0jbmN+ndJKQjL2DlMdVcTSnNd44E=";
    };
    "aarch64-linux" = pkgs.fetchurl {
      url = "https://github.com/oven-sh/bun/releases/download/bun-v${bunVersion}/bun-linux-aarch64.zip";
      hash = "sha256-SxozLuhhmD65O8/m93D/+U4+MbLDiL2uo8jtNeWO7Q4=";
    };
    "x86_64-linux" = pkgs.fetchurl {
      url = "https://github.com/oven-sh/bun/releases/download/bun-v${bunVersion}/bun-linux-x64-baseline.zip";
      hash = "sha256-GE+0WV8NQBohfPfHjBvEMLqDMU2reouUgFurv3+nCX8=";
    };
  };
  bun = pkgs.bun.overrideAttrs (prev: {
    version = bunVersion;
    src = bunSources.${pkgs.stdenv.hostPlatform.system};
    passthru = prev.passthru // {
      sources = bunSources;
    };
  });
in
{
  # Project devenv: monorepo DX only (Bun, git, rig CLI).
  # ADR: docs/adr/2026-09-01-root-devenv-dx-only-adr.md
  # Agent environments: rig compose + rig shell / attach — not devenv profiles.
  packages = [
    pkgs.git
    pkgs.nodejs_22
    bun
    pkgs.direnv
  ] ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.bubblewrap ];

  languages.javascript.bun.enable = true;
  languages.javascript.bun.package = bun;

  # Run the checkout sources. `${./rig/src/index.ts}` would copy *only* that
  # file into the Nix store, and Bun then fails on `./lib/root.ts`.
  scripts.rig.exec = ''
    exec bun run "$DEVENV_ROOT/rig/src/index.ts" "$@"
  '';
  scripts.kit.exec = ''
    exec bun run "$DEVENV_ROOT/rig/src/index.ts" "$@"
  '';
  scripts.agentfile.exec = ''
    exec bun run "$DEVENV_ROOT/rig/src/index.ts" "$@"
  '';

  enterShell = ''
    export RIG_ROOT="$DEVENV_ROOT"
    export KIT_ROOT="$DEVENV_ROOT"
    export AGENTFILE_ROOT="$DEVENV_ROOT"
    ${lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
      export RIG_BWRAP="${lib.getExe pkgs.bubblewrap}"
      export KIT_BWRAP="${lib.getExe pkgs.bubblewrap}"
    ''}
  '';
}

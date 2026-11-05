{ pkgs, lib, ... }:
let
  # One pinned Rust nightly for the CLI and runtime builds. devenv cannot read
  # the repo-root rust-toolchain.toml, so the date and the flake revs are
  # repeated here — the same ones .gitlab-ci.yml and scripts/build-*.sh use.
  # scripts/check-rust-toolchain.sh fails when the dates drift.
  rustOverlay = import (builtins.getFlake "github:oxalica/rust-overlay/4ca2963243427cb86bd6b4d9ca6010db0162a619");
  rust = (pkgs.extend rustOverlay).rust-bin.nightly."2026-10-08".default;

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
  # Agent environments: rig build + rig shell / attach — not devenv profiles.
  packages = [
    pkgs.git
    pkgs.nodejs_22
    bun
    pkgs.direnv
  ] ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [
    pkgs.bubblewrap
    pkgs.qemu
    pkgs.xorriso
    pkgs.e2fsprogs
    pkgs.openssh
    pkgs.curl
    rust
    # Host C toolchain for build scripts and proc-macros: without it a local
    # `cargo check` fails at the link step with `linker 'cc' not found`.
    pkgs.stdenv.cc
  ];

  languages.javascript.bun.enable = true;
  languages.javascript.bun.package = bun;

  # Run the Rust CLI from source.
  scripts.rig.exec = ''
    exec cargo run --quiet --manifest-path ${toString ./rig-cli/Cargo.toml} -- "$@"
  '';
  scripts.test-rig-vms.exec = ''
    exec bash ${toString ./scripts/test-rig-vms.sh} "$@"
  '';
  enterShell = ''
    export RIG_ROOT="${toString ./.}"
    ${lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
      export RIG_BWRAP="${lib.getExe pkgs.bubblewrap}"
      export RIG_VM_OVMF="${pkgs.qemu}/share/qemu/edk2-x86_64-code.fd"
      export RIG_VM_AAVMF="${pkgs.qemu}/share/qemu/edk2-aarch64-code.fd"
    ''}
  '';
}

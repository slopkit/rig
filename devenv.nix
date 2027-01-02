{ pkgs, lib, ... }:
let
  # A prebuilt mbx keeps a fresh shell from evaluating a second nixpkgs and
  # building the cache client. The helper returns null on a system without a
  # pinned release, which drops back to plain cargo.
  mbx = import ./nix/mbx.nix { inherit pkgs; };

  # One pinned stable Rust for the CLI and runtime builds. devenv cannot read
  # the repo-root rust-toolchain.toml, so the release and the flake revs are
  # repeated here — the same ones .gitlab-ci.yml and
  # scripts/lib/rust-toolchain.sh use. The release scripts read that file, not a
  # copy of their own. scripts/check-rust-toolchain.sh fails when they drift.
  rustOverlay = import (
    builtins.getFlake "github:oxalica/rust-overlay/a1f0647af3cee99ebb5588c72b326ec46437bd9f"
  );
  rust = (pkgs.extend rustOverlay).rust-bin.stable."1.101.0".default;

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
    pkgs.nodejs_26
    bun
    pkgs.direnv
  ]
  ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [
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
  ]
  ++ lib.optional (mbx != null) mbx;

  languages.javascript.bun.enable = true;
  languages.javascript.bun.package = bun;

  # Run the Rust CLI from source.
  scripts.rig.exec = ''
    exec ${
      if mbx != null then "mbx" else "cargo"
    } run --quiet --manifest-path ${toString ./rig-cli/Cargo.toml} -- "$@"
  '';
  scripts.test-rig-vms.exec = ''
    exec bash ${toString ./scripts/test-rig-vms.sh} "$@"
  '';
  enterShell = ''
    export RIG_ROOT="${toString ./.}"
    # `mbx build|clippy|test` reads compiler outputs other checkouts and CI
    # already produced from the shared cache on omega (namespace slopkit/rig).
    # A local shell only reads; only a protected CI branch publishes.
    # The cache server answers reads only with a bearer token, so point mbx at it
    # only when one is exported (MBX_REMOTE_TOKEN, the `slopkit` group read
    # token). Without one, mbx keeps to the local cache in ~/.cache/mbx instead of
    # logging a 401 per compiler action.
    # An agent session has that token as MBX_CACHE_TOKEN, the name CI uses.
    if [ -n "''${MBX_CACHE_TOKEN:-}" ]; then
      export MBX_REMOTE_TOKEN="''${MBX_REMOTE_TOKEN:-$MBX_CACHE_TOKEN}"
    fi
    if [ -n "''${MBX_REMOTE_TOKEN:-}" ]; then
      export MBX_REMOTE_URL="''${MBX_REMOTE_URL:-https://mbx-cache.techtailors.net}"
      export MBX_REMOTE_NAMESPACE="''${MBX_REMOTE_NAMESPACE:-slopkit/rig}"
      export MBX_REMOTE_MODE="''${MBX_REMOTE_MODE:-read-only}"
    fi
    ${lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
      export RIG_BWRAP="${lib.getExe pkgs.bubblewrap}"
      export RIG_VM_OVMF="${pkgs.qemu}/share/qemu/edk2-x86_64-code.fd"
      export RIG_VM_AAVMF="${pkgs.qemu}/share/qemu/edk2-aarch64-code.fd"
    ''}
  '';
}

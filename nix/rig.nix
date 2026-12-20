# `rig` and `rig-runtime` built from this checkout, for NixOS hosts.
#
# Release binaries are static musl builds made outside Nix
# (scripts/build-*-musl.sh); a NixOS box module wants store packages instead,
# so the box runs the CLI and runtime of the same commit and their versions
# always agree (a CLI that finds a runtime of another version restarts it).
#
# nixpkgs' rustc builds them (1.99.1 at the pinned nixpkgs, the release in
# rust-toolchain.toml), not the rust-overlay toolchain the release scripts use;
# the box needs no reproducible release bytes.
{
  lib,
  rustPlatform,
  makeWrapper,
  pkg-config,
  dbus,
  aws-lc,
  zstd,
  sqlite,
  bubblewrap,
  git,
  nix,
  src,
  version,
}:
let
  analyticsHash = "sha256-zB6yn2T023ZC0AQNuQONtDbNGYZpwuEPfB9fjmFefZY=";
  common = {
    inherit version src;
    nativeBuildInputs = [
      pkg-config
      makeWrapper
    ];
    # nixpkgs' rustPlatform makes -sys crates link system libraries
    # (aws-lc, zstd, sqlite) instead of building their vendored copies.
    buildInputs = [
      dbus
      aws-lc
      zstd
      sqlite
    ];
    # Unit tests run in CI with the pinned toolchain; several need a nix
    # daemon or network.
    doCheck = false;
    env = {
      RIG_RELEASE_VERSION = version;
      RIG_BUILD_SHA = "nix";
      RIG_BUILD_DATE = "unknown";
    };
  };
  # The runtime spawns nix, bwrap and git; put the store's on PATH so a unit
  # with a bare PATH still finds them.
  runtimePath = lib.makeBinPath [
    bubblewrap
    git
    nix
  ];
in
{
  rig = rustPlatform.buildRustPackage (
    common
    // {
      pname = "rig";
      cargoRoot = "rig-cli";
      buildAndTestSubdir = "rig-cli";
      cargoLock = {
        lockFile = ../rig-cli/Cargo.lock;
        outputHashes."slopkit-analytics-0.1.0" = analyticsHash;
      };
      postInstall = ''
        wrapProgram $out/bin/rig --suffix PATH : ${runtimePath}
      '';
      meta = {
        description = "SlopKit Rig CLI";
        mainProgram = "rig";
        license = lib.licenses.eupl12;
      };
    }
  );
  runtime = rustPlatform.buildRustPackage (
    common
    // {
      pname = "rig-runtime";
      cargoRoot = "runtime-rs";
      buildAndTestSubdir = "runtime-rs";
      cargoBuildFlags = [
        "-p"
        "rig-runtime"
      ];
      cargoLock = {
        lockFile = ../runtime-rs/Cargo.lock;
        outputHashes."slopkit-analytics-0.1.0" = analyticsHash;
      };
      postInstall = ''
        wrapProgram $out/bin/rig-runtime --suffix PATH : ${runtimePath}
      '';
      meta = {
        description = "SlopKit Rig runtime";
        mainProgram = "rig-runtime";
        license = lib.licenses.eupl12;
      };
    }
  );
}

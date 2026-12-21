# A macOS SDK for the Linux cross-build of the rig CLI (scripts/build-rig-darwin.sh).
#
# On macOS, reqwest 0.13 verifies certificates with rustls-platform-verifier,
# which links the Security and CoreFoundation frameworks. zig bundles libSystem
# but no framework stubs, so the link needs an SDK: cargo-zigbuild reads it from
# SDKROOT.
#
# Apple's own SDK may only be used on Apple hardware (Xcode and Apple SDKs
# Agreement, §2.5 and §2.7). osxcross-open-sdk is built only from Apple's open
# source releases (APSL 2.0) and its own stubs (0BSD), and is meant to be shared
# in CI. Its licences ship in usr/share/licenses/open-sdk/. Background:
# docs/superpowers/research/2026-12-20-macos-sdk-cross-build-licensing.md.
#
# The output is the SDK directory itself: point SDKROOT at it.
{ pkgs }:
let
  release = "232a9d8";
  sdkVersion = "15.5";
in
pkgs.runCommand "macos-open-sdk-${sdkVersion}-${release}"
  {
    nativeBuildInputs = [
      pkgs.gnutar
      pkgs.xz
    ];
  }
  ''
    mkdir -p $out
    tar -xJf ${
      pkgs.fetchurl {
        url = "https://github.com/tpoechtrager/osxcross-open-sdk/releases/download/${release}/MacOSX${sdkVersion}-open-sdk-${release}.tar.xz";
        hash = "sha256-hON7tZMqxGEiuUqbm3TIqphHVNiWrhw9eyxhkCGC+wQ=";
      }
    } -C $out --strip-components=1
  ''

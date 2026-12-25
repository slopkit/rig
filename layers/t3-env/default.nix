# T3 env layer — what T3 Code's SSH launcher and server need in a session.
#
# The launcher script (`ssh … sh -s`) needs sh, coreutils (sha256sum, nohup,
# mktemp), grep, ps, kill, tar, gzip and curl or wget, and starts the server
# from `$SHELL -l -c`. Base, shell and unix-tools bring most of them; this
# layer adds procps, the FHS loader for the release archive's prebuilt `t3`,
# `rig` (T3's provider command, `rig acp`), and the "Rig" provider seeded into
# ~/.t3/userdata/settings.json by a login-shell profile script.
{
  lib,
  layers,
  pkgs,
  ...
}:
let
  # The same derivation as this flake's `packages.<system>.rig` (flake.nix
  # boxPackages): the Rust trees and VERSION of this checkout.
  rig =
    (pkgs.callPackage ../../nix/rig.nix {
      version = lib.trim (builtins.readFile ../../VERSION);
      src = lib.fileset.toSource {
        root = ../..;
        fileset = lib.fileset.unions [
          ../../VERSION
          ../../rig-cli
          ../../runtime-rs
        ];
      };
    }).rig;
  # `rig` in the session root, where buildEnv links it.
  rigPath = "/bin/rig";
  seed = pkgs.runCommand "t3-env-profile" { } ''
    mkdir -p "$out/etc/profile.d"
    substitute ${./seed-rig-provider.sh} "$out/etc/profile.d/t3-rig-provider.sh" \
      --replace-fail @rig@ ${rigPath}
  '';
in
{
  description = "T3 Code server host: procps, the FHS loader, rig (T3's Rig provider over `rig acp`) and the provider seeded into T3's settings.json.";

  compose = [ layers."fhs-loader" ];

  packages = [
    pkgs.procps
    rig
    seed
  ];

  sandbox = {
    # `rig acp` reaches the runtime on the pod's loopback (RIG_RUNTIME_URL).
    network.allow = [ { ip = "127.0.0.1"; } ];
    fs.writeAllow = [ "/home/agent" ];
  };
}

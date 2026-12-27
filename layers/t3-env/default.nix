# T3 env layer — what T3 Code's SSH launcher and server need in a session.
#
# The launcher script (`ssh … sh -s`) needs sh, coreutils (sha256sum, nohup,
# mktemp), grep, ps, kill, tar, gzip and curl or wget, and starts the server
# from `$SHELL -l -c`. Base, shell and unix-tools bring most of them; this
# layer adds procps, the FHS loader for the release archive's prebuilt `t3`,
# `rig` (T3's provider command, `rig acp`), the "Rig" provider seeded into
# ~/.t3/userdata/settings.json by a login-shell profile script, and a `t3` that
# has the runtime fetch the release the launcher wants once for every home.
#
# What the runtime does for a T3 home is `home` below. Rig itself knows nothing
# about T3.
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
          ./box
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
  t3 = pkgs.runCommand "t3-env-t3" { } ''
    install -Dm755 ${./t3.sh} "$out/bin/t3"
  '';
  releases = "https://github.com/pingdotgg/t3code/releases/download/v{version}";
in
{
  description = "T3 Code server host: procps, the FHS loader, rig (T3's Rig provider over `rig acp`) and the provider seeded into T3's settings.json.";

  compose = [ layers."fhs-loader" ];

  packages = [
    pkgs.procps
    rig
    seed
    t3
  ];

  home = {
    # T3's `rig acp` calls the runtime as the home's owner.
    runtimeAccess = true;
    # T3 keeps its projects and worktrees in the home; its threads work there.
    workspace = true;
    # The files of the threads that show the owner's other rig sessions.
    sessionView = true;
    artifacts.t3 = {
      archive = "${releases}/t3-{version}-{platform}.tar.gz";
      checksums = "${releases}/SHA256SUMS";
      # T3's CLI_ARCHIVE_PLATFORM_KEYS.
      platforms = {
        x86_64-linux = "linux-x64";
        aarch64-linux = "linux-arm64";
      };
      executable = "t3";
      # The launcher's marker of a finished install.
      files.".install-complete" = "{version}\n";
    };
  };

  sandbox = {
    # `rig acp` reaches the runtime on the pod's loopback (RIG_RUNTIME_URL).
    network.allow = [ { ip = "127.0.0.1"; } ];
    fs.writeAllow = [ "/home/agent" ];
  };
}

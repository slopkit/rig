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
# view/ shows the owner's other rig sessions as T3 threads: `rig-t3`, which T3
# runs as that provider, and `rig-t3-view`, which the runtime keeps running. It
# also brings `glab` and `gh`, which the owner signs in to, and a `git` that
# trusts no repository in ~/sessions.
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
  seed = pkgs.runCommand "t3-env-profile" { } ''
    mkdir -p "$out/etc/profile.d"
    substitute ${./seed-rig-provider.sh} "$out/etc/profile.d/t3-rig-provider.sh" \
      --replace-fail @adapter@ /bin/rig-t3
  '';
  t3 = pkgs.runCommand "t3-env-t3" { } ''
    install -Dm755 ${./t3.sh} "$out/bin/t3"
  '';
  view = pkgs.runCommand "t3-env-view" { } ''
    mkdir -p "$out/lib/rig-t3" "$out/bin"
    cp ${./view}/*.mjs "$out/lib/rig-t3/"
    for command in rig-t3:adapter rig-t3-view:service; do
      printf '#!%s\nexec %s --disable-warning=ExperimentalWarning %s "$@"\n' \
        ${pkgs.runtimeShell} ${lib.getExe pkgs.nodejs-slim_26} "$out/lib/rig-t3/''${command#*:}.mjs" >"$out/bin/''${command%:*}"
    done
    chmod +x "$out"/bin/*
  '';
  bash = lib.getExe pkgs.bash;
  realGit = lib.getExe pkgs.gitMinimal;
  # Instead of layers.git: two packages with a bin/git do not merge.
  git = pkgs.runCommand "t3-env-git" { meta.mainProgram = "git"; } ''
    mkdir -p "$out/bin"
    substitute ${./view/git.sh} "$out/bin/git" --replace-fail @bash@ ${bash} \
      --replace-fail @git@ ${realGit} --replace-fail @bwrap@ ${lib.getExe pkgs.bubblewrap}
    chmod +x "$out/bin/git"
  '';
  forge =
    name: package:
    pkgs.runCommand "t3-env-${name}" { } ''
      mkdir -p "$out/bin"
      substitute ${./view/forge.sh} "$out/bin/${name}" --replace-fail @bash@ ${bash} \
        --replace-fail @name@ ${name} --replace-fail @real@ ${lib.getExe package} \
        --replace-fail @git@ ${realGit} --replace-fail @view_git@ ${lib.getExe git}
      chmod +x "$out/bin/${name}"
    '';
  releases = "https://github.com/pingdotgg/t3code/releases/download/v{version}";
in
{
  description = "T3 Code server host: procps, the FHS loader, rig (T3's Rig provider over `rig acp`), the provider seeded into T3's settings.json, and the owner's rig sessions as T3 threads.";

  compose = [ layers."fhs-loader" ];

  packages = [
    pkgs.procps
    # T3's launcher compares with `cmp`; without it every login restarts the server.
    pkgs.diffutils
    rig
    seed
    t3
    view
    git
    (forge "glab" pkgs.glab)
    (forge "gh" pkgs.gh)
  ];

  home = {
    # T3's `rig acp` calls the runtime as the home's owner.
    runtimeAccess = true;
    # T3 keeps its projects and worktrees in the home; its threads work there.
    workspace = true;
    # The files of the threads that show the owner's other rig sessions.
    sessionView = true;
    # From a login shell, like T3's launcher: its profile seeds T3's settings.
    service = {
      command = [
        "/bin/bash"
        "-lc"
        "exec rig-t3-view"
      ];
      stopUnusedAfterMs = 48 * 60 * 60 * 1000;
    };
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

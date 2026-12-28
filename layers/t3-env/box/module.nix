# T3 Code on a NixOS rig box: `t3 serve` beside the runtime as the same user,
# with T3's "Rig" provider seeded. What `rig box setup --with t3-env` does
# elsewhere (mod.rs). Import `nixosModules.rig-box-t3-env`, which brings
# `nixosModules.rig-box` along.
#
# Design: docs/superpowers/specs/2026-12-19-rig-box-design.md
# ADR: docs/adr/2026-12-19-t3-code-box-adr.md
{ rigPackages }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.rig-box;
  box = cfg.addOn;
  flakePackages = rigPackages.${pkgs.stdenv.hostPlatform.system} or { };
  # The rig on the system PATH, not a store path: a rig upgrade then needs no
  # change to T3's settings and no T3 restart.
  rigCommand = "/run/current-system/sw/bin/rig";

  seedT3 = pkgs.writeShellScript "rig-box-seed-t3" ''
    set -euo pipefail
    exec ${pkgs.python3}/bin/python3 -I ${./seed-t3.py} \
      --settings ${lib.escapeShellArg "${cfg.t3.baseDir}/userdata/settings.json"} \
      --t3 ${lib.getExe cfg.t3.package} \
      --rig ${lib.escapeShellArg rigCommand}
  '';

  # T3's token, as `rig box setup` keeps it: kept while the runtime accepts
  # it, else minted with the administrative token, replacing the old one so
  # its sessions (T3's threads) move to the new token.
  mintT3Token = pkgs.writeShellScript "rig-box-t3-token" ''
    set -euo pipefail
    exec ${lib.getExe cfg.package} box token \
      --url ${lib.escapeShellArg box.runtimeUrl} \
      --admin-token-file ${lib.escapeShellArg box.adminTokenFile} \
      --token-file ${lib.escapeShellArg box.tokenFile} \
      --label "t3 on $(cat /proc/sys/kernel/hostname)" \
      --wait 120
  '';

  startT3 = pkgs.writeShellScript "rig-box-t3" ''
    set -euo pipefail
    # `rig acp`, which T3 starts per thread, inherits these and uses the box
    # runtime instead of starting a background runtime of its own. The token
    # is T3's scoped JWT, never the administrative one.
    RIG_RUNTIME_TOKEN="$(cat ${lib.escapeShellArg box.tokenFile})"
    export RIG_RUNTIME_TOKEN
    exec ${lib.getExe cfg.t3.package} serve \
      --host 127.0.0.1 \
      --port ${toString cfg.t3.port} \
      --base-dir ${lib.escapeShellArg cfg.t3.baseDir}
  '';

  connectT3 = pkgs.writeShellScript "rig-box-t3-connect" ''
    set -euo pipefail
    stamp=${lib.escapeShellArg "${cfg.t3.baseDir}/.rig-box-connect-requested"}
    [ -e "$stamp" ] && exit 0
    ${lib.getExe cfg.t3.package} connect --for ${lib.escapeShellArg (toString cfg.t3.connectFor)} \
      --base-dir ${lib.escapeShellArg cfg.t3.baseDir}
    touch "$stamp"
  '';

  # What T3's headless preview browser (a downloaded Chromium) links against;
  # the list `t3 browser setup` installs with apt on Debian and Ubuntu
  # (apps/server/src/preview/PreviewBrowserHost.ts, DEBIAN_PACKAGES).
  browserLibraries = with pkgs; [
    nss
    nspr
    glib
    atk
    at-spi2-atk
    at-spi2-core
    dbus
    libx11
    libxcb
    libxcomposite
    libxdamage
    libxext
    libxfixes
    libxrandr
    libxkbcommon
    libgbm
    alsa-lib
    expat
    cups
    pango
    cairo
  ];
in
{
  options.services.rig-box.t3 = {
    package = lib.mkOption {
      type = lib.types.package;
      default = flakePackages.t3code;
      defaultText = lib.literalExpression "rig.packages.\${system}.t3code";
      description = ''
        T3 Code's `t3`. The provider is seeded only for T3 versions the
        seeding script was tested with; other versions get the wizard rows
        in the journal instead.
      '';
    };

    port = lib.mkOption {
      type = lib.types.port;
      default = 3773;
      description = "Loopback port of `t3 serve`.";
    };

    baseDir = lib.mkOption {
      type = lib.types.str;
      default = "${box.home}/.t3";
      defaultText = lib.literalExpression ''"''${home}/.t3"'';
      description = ''
        T3's data directory. Keep the default: the desktop SSH launcher and
        the `t3` CLI find the running server through
        `~/.t3/userdata/server-runtime.json`.
      '';
    };

    seedProvider = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Upsert the "Rig" provider (`providerInstances.rig`, Local ACP command
        `rig acp`) into T3's settings.json before T3 starts.
      '';
    };

    hostname = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "t3.box.example.com";
      description = ''
        Serve T3 at this name through Caddy, with a certificate from ACME
        (opens ports 80 and 443). Point the name's DNS at the box first, then
        pair a client with `t3 pair`.
      '';
    };

    connectFor = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "me@example.com";
      description = ''
        Ask the T3 Connect account of this address to add the box
        (`t3 connect --for`), once. Approve the printed code (in the
        journal of `rig-box-t3-connect`) from a signed-in device.
      '';
    };

    browser = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Make the libraries and fonts of T3's headless preview browser
        available through nix-ld, which `t3 browser setup` installs with apt
        elsewhere.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    # The desktop SSH launcher downloads T3's generic Linux build into
    # ~/.t3/runtime when the box's T3 is another version, and T3's preview
    # browser is a downloaded Chromium: both need a dynamic loader at the FHS
    # path.
    programs.nix-ld.enable = true;
    programs.nix-ld.libraries = lib.optionals cfg.t3.browser browserLibraries;
    fonts.packages = lib.optionals cfg.t3.browser [ pkgs.dejavu_fonts ];

    environment.systemPackages = [ cfg.t3.package ];

    # Between the runtime and T3: make sure T3's token validates, mint it
    # when not. It reruns whenever the runtime restarts (partOf), and T3
    # restarts whenever it reruns (T3 requires it), so a new token always
    # reaches T3's environment.
    systemd.services.rig-box-t3-token = {
      description = "T3's scoped runtime token (rig box)";
      wantedBy = [ "multi-user.target" ];
      requires = [ "rig-box-runtime.service" ];
      after = [ "rig-box-runtime.service" ];
      partOf = [ "rig-box-runtime.service" ];
      environment = {
        HOME = box.home;
        PATH = lib.mkForce box.userPath;
      };
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        User = cfg.user;
        Group = box.group;
        UMask = "0077";
        ExecStart = mintT3Token;
      };
    };

    systemd.services.rig-box-t3 = {
      description = "T3 Code server (rig box)";
      wantedBy = [ "multi-user.target" ];
      requires = [
        "rig-box-runtime.service"
        "rig-box-t3-token.service"
      ];
      after = [
        "rig-box-runtime.service"
        "rig-box-t3-token.service"
      ];
      environment = {
        HOME = box.home;
        PATH = lib.mkForce box.userPath;
        T3CODE_NO_BROWSER = "1";
        RIG_RUNTIME_URL = box.runtimeUrl;
      };
      serviceConfig = {
        User = cfg.user;
        Group = box.group;
        WorkingDirectory = box.home;
        ExecStartPre = lib.optional cfg.t3.seedProvider seedT3;
        ExecStart = startT3;
        Restart = "on-failure";
        RestartSec = 5;
      };
    };

    systemd.services.rig-box-t3-connect = lib.mkIf (cfg.t3.connectFor != null) {
      description = "Ask T3 Connect to add this rig box";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [
        "network-online.target"
        "rig-box-t3.service"
      ];
      requires = [ "rig-box-t3.service" ];
      environment = {
        HOME = box.home;
        PATH = lib.mkForce box.userPath;
      };
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        User = cfg.user;
        Group = box.group;
        ExecStart = connectT3;
      };
    };

    services.caddy = lib.mkIf (cfg.t3.hostname != null) {
      enable = true;
      virtualHosts.${cfg.t3.hostname}.extraConfig = ''
        reverse_proxy 127.0.0.1:${toString cfg.t3.port}
      '';
    };
    networking.firewall.allowedTCPPorts = lib.mkIf (cfg.t3.hostname != null) [
      80
      443
    ];
  };
}

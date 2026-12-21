# services.rig-box: a NixOS host that runs rig-runtime and `t3 serve` side by
# side as one user, with T3's "Rig" provider seeded.
#
# Design: docs/superpowers/specs/2026-12-19-rig-box-design.md
# ADR: docs/adr/2026-12-19-t3-code-box-adr.md
#
# `rigPackages` is the flake's `packages`, so the defaults are the rig, runtime
# and T3 builds of the flake that exports this module.
{ rigPackages }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.rig-box;
  system = pkgs.stdenv.hostPlatform.system;
  flakePackages = rigPackages.${system} or { };
  user = config.users.users.${cfg.user};
  home = user.home;
  group = user.group;

  runtimeUrl = "http://127.0.0.1:${toString cfg.runtime.port}";
  rigConfigDir = "${home}/.config/rig";
  # The runtime's administrative token: the runtime unit and the box owner's
  # `rig` (through runtime.json) use it, T3 never does.
  adminTokenFile = "${rigConfigDir}/box-admin-token";
  # T3's scoped JWT (acp, session:create, upload), minted by
  # rig-box-t3-token. Before the split this file held the administrative token.
  tokenFile = "${rigConfigDir}/box-runtime-token";
  # The rig on the system PATH, not a store path: a rig upgrade then needs no
  # change to T3's settings and no T3 restart.
  rigCommand = "/run/current-system/sw/bin/rig";

  python = pkgs.python3.withPackages (ps: [ ps.tomlkit ]);

  # Login-like PATH for processes T3 and the runtime start (terminals, git
  # hooks, `rig acp`): the system profile, the user's profile, setuid wrappers.
  userPath = lib.concatStringsSep ":" [
    "/run/wrappers/bin"
    "${home}/.nix-profile/bin"
    "/etc/profiles/per-user/${cfg.user}/bin"
    "/nix/var/nix/profiles/default/bin"
    "/run/current-system/sw/bin"
  ];

  prepareRuntime = pkgs.writeShellScript "rig-box-prepare-runtime" ''
    set -euo pipefail
    umask 077
    mkdir -p ${lib.escapeShellArg rigConfigDir}
    # The administrative token, as `rig box setup` writes it: 32 random bytes
    # as 64 hex characters, no newline, mode 0600, generated once. A box set
    # up before T3 got its own token kept the administrative one in
    # box-runtime-token: it moves here unchanged.
    if [ ! -s ${lib.escapeShellArg adminTokenFile} ]; then
      if ${pkgs.gnugrep}/bin/grep -qxE '[0-9a-f]{64}' ${lib.escapeShellArg tokenFile} 2>/dev/null; then
        cp ${lib.escapeShellArg tokenFile} ${lib.escapeShellArg adminTokenFile}.tmp
      else
        ${pkgs.coreutils}/bin/head -c 32 /dev/urandom | ${pkgs.coreutils}/bin/od -An -tx1 \
          | ${pkgs.coreutils}/bin/tr -d ' \n' > ${lib.escapeShellArg adminTokenFile}.tmp
      fi
      mv ${lib.escapeShellArg adminTokenFile}.tmp ${lib.escapeShellArg adminTokenFile}
    fi
    ${lib.optionalString (cfg.agents != null) ''
      ${python}/bin/python3 -I ${./acp-agents.py} ${lib.escapeShellArg "${rigConfigDir}/config.toml"} \
        ${lib.escapeShellArgs cfg.agents}
    ''}
  '';

  # `rig runtime start --foreground` as `rig box setup`'s unit runs it: it
  # writes ~/.config/rig/runtime.json (url, token, port) from the same
  # environment before it starts the runtime, so `rig` in a shell on the box
  # finds the box runtime even without RIG_RUNTIME_URL.
  startRuntime = pkgs.writeShellScript "rig-box-runtime" ''
    set -euo pipefail
    RIG_RUNTIME_TOKEN="$(cat ${lib.escapeShellArg adminTokenFile})"
    export RIG_RUNTIME_TOKEN
    exec ${lib.getExe cfg.package} runtime start --foreground
  '';

  seedT3 = pkgs.writeShellScript "rig-box-seed-t3" ''
    set -euo pipefail
    exec ${python}/bin/python3 -I ${./seed-t3.py} \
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
      --url ${lib.escapeShellArg runtimeUrl} \
      --admin-token-file ${lib.escapeShellArg adminTokenFile} \
      --token-file ${lib.escapeShellArg tokenFile} \
      --wait 120
  '';

  startT3 = pkgs.writeShellScript "rig-box-t3" ''
    set -euo pipefail
    # `rig acp`, which T3 starts per thread, inherits these and uses the box
    # runtime instead of starting a background runtime of its own. The token
    # is T3's scoped JWT, never the administrative one.
    RIG_RUNTIME_TOKEN="$(cat ${lib.escapeShellArg tokenFile})"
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
  options.services.rig-box = {
    enable = lib.mkEnableOption "a rig box: rig-runtime and T3 Code's server as one user";

    user = lib.mkOption {
      type = lib.types.str;
      example = "alice";
      description = ''
        The unprivileged account that runs the runtime and T3. Declare it in
        `users.users`; its home holds T3's data, the rig config and the
        runtime's sessions.
      '';
    };

    agents = lib.mkOption {
      type = lib.types.nullOr (lib.types.listOf lib.types.str);
      default = null;
      example = [
        "wito-opencode"
        "claude-code"
      ];
      description = ''
        The agents T3's model picker offers, written to `[acp] agents` in the
        user's `~/.config/rig/config.toml` before the runtime starts (the rest
        of the file is kept). `null` leaves the file alone, so the picker
        offers every agent built or pulled on the box.
      '';
    };

    package = lib.mkOption {
      type = lib.types.package;
      default = flakePackages.rig;
      defaultText = lib.literalExpression "rig.packages.\${system}.rig";
      description = "The `rig` CLI. T3 starts `rig acp` for every thread.";
    };

    runtime = {
      package = lib.mkOption {
        type = lib.types.package;
        default = flakePackages.rig-runtime;
        defaultText = lib.literalExpression "rig.packages.\${system}.rig-runtime";
        description = "The rig runtime. Keep it on the same commit as `package`.";
      };

      port = lib.mkOption {
        type = lib.types.port;
        default = 7443;
        description = ''
          The runtime's plain HTTP port. It listens on every interface; keep
          the port closed in the firewall (the default) and use SSH or the
          runtime's own TLS setup to reach it from elsewhere.
        '';
      };

      workspace = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "/home/alice/agents";
        description = ''
          A git checkout of an agent workspace (a flake built on
          `rig.lib.workspace`). When set, the runtime runs there and builds the
          agents it names from it; otherwise it starts in the user's home and
          runs published agents (`name:latest`, `rig pull`).
        '';
      };

      ssh.listen = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "0.0.0.0:2222";
        description = ''
          Run the runtime's built-in SSH server on this `host:port`
          (`RIG_SSH_LISTEN`): `ssh <session>@box` for exec, shells and
          loopback forwards, with keys bound to runtime tokens
          (`rig runner add`). A token with `acp` may open shells in the
          sessions it reaches. Off by default; open the port in the firewall
          yourself.
        '';
      };

      environment = lib.mkOption {
        type = lib.types.attrsOf lib.types.str;
        default = { };
        example = {
          RIG_SESSION_IDLE_TIMEOUT_MS = "1800000";
        };
        description = "Extra environment for the runtime (`RIG_*` settings, harness credentials).";
      };
    };

    t3 = {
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
        default = "${home}/.t3";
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
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = config.users.users ? ${cfg.user} && cfg.user != "root";
        message = "services.rig-box.user must name a non-root account declared in users.users.";
      }
    ];

    # Sessions run in bubblewrap, which needs unprivileged user namespaces.
    # Hardened kernels also need security.unprivilegedUsernsClone.
    security.allowUserNamespaces = true;

    # The runtime builds and copies agents with flakes.
    nix.settings.experimental-features = [
      "nix-command"
      "flakes"
    ];

    # The desktop SSH launcher downloads T3's generic Linux build into
    # ~/.t3/runtime when the box's T3 is another version, and T3's preview
    # browser is a downloaded Chromium: both need a dynamic loader at the FHS
    # path.
    programs.nix-ld.enable = true;
    programs.nix-ld.libraries = lib.optionals cfg.t3.browser browserLibraries;
    fonts.packages = lib.optionals cfg.t3.browser [ pkgs.dejavu_fonts ];

    environment.systemPackages = [
      cfg.package
      cfg.t3.package
      pkgs.bubblewrap
      pkgs.git
    ];
    # `rig` in a shell on the box talks to the box runtime; the token comes
    # from ~/.config/rig/runtime.json, the administrative one: the box's
    # owner. A T3 terminal inherits T3's scoped token instead, which still
    # reaches T3's sessions (`rig shell .`).
    environment.variables.RIG_RUNTIME_URL = runtimeUrl;

    systemd.services.rig-box-runtime = {
      description = "rig runtime (rig box)";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [
        "network-online.target"
        "nix-daemon.socket"
      ];
      environment = {
        HOME = home;
        PATH = lib.mkForce "${
          lib.makeBinPath [
            pkgs.bubblewrap
            pkgs.git
            config.nix.package
            pkgs.coreutils
          ]
        }:${userPath}";
        RIG_RUNTIME_PLAIN = "1";
        RIG_RUNTIME_PORT = toString cfg.runtime.port;
        RIG_RUNTIME_BIN = lib.getExe cfg.runtime.package;
      }
      // lib.optionalAttrs (cfg.runtime.ssh.listen != null) {
        RIG_SSH_LISTEN = cfg.runtime.ssh.listen;
      }
      // cfg.runtime.environment;
      serviceConfig = {
        User = cfg.user;
        Group = group;
        WorkingDirectory = if cfg.runtime.workspace != null then cfg.runtime.workspace else home;
        ExecStartPre = prepareRuntime;
        ExecStart = startRuntime;
        Restart = "on-failure";
        RestartSec = 5;
        # SIGTERM drains sessions: up to RIG_SHUTDOWN_TURN_GRACE_MS plus
        # RIG_SHUTDOWN_GRACE_MS (85 s by default).
        TimeoutStopSec = 120;
      };
    };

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
        HOME = home;
        PATH = lib.mkForce userPath;
      };
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        User = cfg.user;
        Group = group;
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
        HOME = home;
        PATH = lib.mkForce userPath;
        T3CODE_NO_BROWSER = "1";
        RIG_RUNTIME_URL = runtimeUrl;
      };
      serviceConfig = {
        User = cfg.user;
        Group = group;
        WorkingDirectory = home;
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
        HOME = home;
        PATH = lib.mkForce userPath;
      };
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        User = cfg.user;
        Group = group;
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

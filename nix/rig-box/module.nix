# services.rig-box: a NixOS host that runs rig-runtime as one user's service.
# Programs beside it are add-ons, modules of their own that a layer ships
# (T3 Code: layers/t3-env/box/module.nix, nixosModules.rig-box-t3-env).
#
# Design: docs/superpowers/specs/2026-12-19-rig-box-design.md
# ADR: docs/adr/2026-12-19-t3-code-box-adr.md
#
# `rigPackages` is the flake's `packages`, so the defaults are the rig and
# runtime builds of the flake that exports this module.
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
  # `rig` (through runtime.json) use it, an add-on never does.
  adminTokenFile = "${rigConfigDir}/box-admin-token";
  # An add-on's scoped JWT (acp, session:create, upload), minted by `rig box
  # token`. A box from before add-ons kept the administrative token here.
  tokenFile = "${rigConfigDir}/box-runtime-token";
  python = pkgs.python3.withPackages (ps: [ ps.tomlkit ]);

  # Login-like PATH for processes the runtime and add-ons start (terminals,
  # git hooks, `rig acp`): the system profile, the user's profile, setuid wrappers.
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
    # up before add-ons had their own token kept the administrative one in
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

in
{
  options.services.rig-box = {
    enable = lib.mkEnableOption "a rig box: rig-runtime as a service of one user";

    user = lib.mkOption {
      type = lib.types.str;
      example = "alice";
      description = ''
        The unprivileged account that runs the runtime and its add-ons.
        Declare it in `users.users`; its home holds the rig config and the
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
        The agents editors are offered as models, written to `[acp] agents` in the
        user's `~/.config/rig/config.toml` before the runtime starts (the rest
        of the file is kept). `null` leaves the file alone, which offers
        every agent built or pulled on the box.
      '';
    };

    package = lib.mkOption {
      type = lib.types.package;
      default = flakePackages.rig;
      defaultText = lib.literalExpression "rig.packages.\${system}.rig";
      description = "The `rig` CLI.";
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

    addOn = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      internal = true;
      readOnly = true;
      description = "What an add-on module (`layers/<name>/box/module.nix`) needs of the box.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.rig-box.addOn = {
      inherit
        home
        group
        runtimeUrl
        adminTokenFile
        tokenFile
        userPath
        ;
    };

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

    environment.systemPackages = [
      cfg.package
      pkgs.bubblewrap
      pkgs.git
    ];
    # `rig` in a shell on the box talks to the box runtime; the token comes
    # from ~/.config/rig/runtime.json, the administrative one: the box's
    # owner.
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

  };
}

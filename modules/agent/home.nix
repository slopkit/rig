# A personal home: what the runtime does for sessions of this agent when the
# runner's operator opened it to logins (`RIG_HOME_LOGINS`). On any other runner
# the declaration does nothing. Later compose entries win; the agent overlay
# wins last. Decision: docs/adr/2026-12-27-personal-homes-adr.md
{ lib }:
{ ... }:
let
  versioned = lib.types.strMatching "https://[^ ]*[{]version[}][^ ]*";
  fileName = lib.types.strMatching "[A-Za-z0-9._-]*[A-Za-z0-9_-][A-Za-z0-9._-]*";
in
{
  options = {
    runtimeAccess = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Give every process that enters the home `RIG_RUNTIME_URL` and
        `RIG_RUNTIME_TOKEN`: this runtime, as the home's owner. The token may
        create sessions and use them over ACP; it mints no tokens.
      '';
    };
    workspace = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Let the owner's other sessions work in a directory of the home: an ACP
        `session/new` with a `cwd` below the home gets that directory.
      '';
    };
    sessionView = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Show the workdirs of the sessions the home's owner reaches at
        `~/sessions/<session name>`, live and writable: a session that starts
        or goes changes the directory under running processes. The files are
        the session's: whatever reads them trusts them no more than the session.
        Only a root runtime on a kernel and filesystem with idmapped mounts
        has it.
      '';
    };
    service = lib.mkOption {
      type = lib.types.nullOr (
        lib.types.submodule {
          options = {
            command = lib.mkOption {
              type = lib.types.nonEmptyListOf lib.types.str;
              description = "Runs inside the home like a command over SSH, and again when it ends.";
            };
            stopUnusedAfterMs = lib.mkOption {
              type = lib.types.ints.positive;
              description = ''
                Stop the home, with everything in it, this long after the last
                SSH connection to it closed. The next login starts it.
              '';
            };
          };
        }
      );
      default = null;
      description = ''
        One process the runtime keeps running in a home somebody uses, across
        restarts of the runtime. It shares the home's processes and network with
        what logins start.
      '';
    };
    artifacts = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule {
          options = {
            archive = lib.mkOption {
              type = versioned;
              description = "URL of a release's `.tar.gz` (one top directory), with `{version}` and `{platform}`.";
            };
            checksums = lib.mkOption {
              type = versioned;
              description = "URL of the release's SHA-256 list, with `{version}`. An archive it does not list is refused.";
            };
            platforms = lib.mkOption {
              type = lib.types.attrsOf (lib.types.strMatching "[A-Za-z0-9._-]+");
              description = "`{platform}` per Nix system.";
              example = {
                "x86_64-linux" = "linux-x64";
              };
            };
            executable = lib.mkOption {
              type = fileName;
              description = "A file in the top directory every release has.";
            };
            files = lib.mkOption {
              type = lib.types.attrsOf lib.types.str;
              default = { };
              description = "Text files the runtime adds to the unpacked release, by name; `{version}` is replaced.";
            };
          };
        }
      );
      default = { };
      description = ''
        Releases the runtime fetches once for all homes, by name. A process in
        the home asks for a version (`POST /v1/homes/artifacts/<name>`,
        `{"version": "1.2.3"}`) and finds it read-only at
        `/run/rig/artifacts/<name>/<version>`.
      '';
    };
  };
}

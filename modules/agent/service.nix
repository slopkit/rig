# Session service submodule. Shared by layer `services` and agent overlays.
{ lib }:
{ ... }:
{
  options = {
    command = lib.mkOption {
      type = lib.types.nullOr (lib.types.listOf lib.types.str);
      default = null;
      description = "argv started inside the session root. Required after compose merge.";
    };
    env = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = { };
    };
    ready = lib.mkOption {
      type = lib.types.nullOr (
        lib.types.submodule {
          options = {
            tcp = lib.mkOption { type = lib.types.str; };
            timeoutMs = lib.mkOption {
              type = lib.types.ints.positive;
              default = 60000;
            };
          };
        }
      );
      default = null;
    };
    work = lib.mkOption {
      type = lib.types.nullOr (
        lib.types.submodule {
          options = {
            kind = lib.mkOption {
              type = lib.types.enum [
                "acp"
                "http"
              ];
            };
            url = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = null;
              description = "Required when kind is http.";
            };
            replay = lib.mkOption {
              type = lib.types.bool;
              default = false;
              description = ''
                The service accepts a caller `idempotencyKey` and re-attaches to
                an already-admitted submission, so the runtime may persist and
                replay an interrupted turn. False for older images.
              '';
            };
          };
        }
      );
      default = null;
    };
    turns = lib.mkOption {
      type = lib.types.nullOr (
        lib.types.submodule {
          options.settleMs = lib.mkOption {
            type = lib.types.ints.positive;
            default = 5000;
            description = "How long the end of a turn waits for this service to settle it.";
          };
        }
      );
      default = null;
      description = ''
        The runtime tells the service about the session's turns: one JSON object
        per line on its stdin when a turn starts, for what a harness says of each
        tool call, and when the turn ended. The service answers the end with
        `{"settled":"<turnId>"}` on stdout. It runs beside the agent and can
        neither stop nor fail a turn (docs/architecture/sessions.md).
      '';
    };
  };
}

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
  };
}

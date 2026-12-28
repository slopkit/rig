# Trigger provider — vendor HTTP ingress (auth, routes, event kinds).
{ config, lib, ... }:
let
  providerIdType = lib.types.strMatching "[a-z0-9][a-z0-9-]*";

  matchValueType = lib.types.either lib.types.str (lib.types.listOf lib.types.str);
in
{
  options = {
    id = lib.mkOption {
      type = providerIdType;
      description = "Provider id referenced by triggers (e.g. slack, gitlab, github).";
    };

    auth = {
      env = lib.mkOption {
        type = lib.types.str;
        description = "SecretSpec env key holding the signing secret or token.";
      };

      header = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "Optional shared-token header name for constant-time compare.";
      };

      hmac = lib.mkOption {
        type = lib.types.nullOr (
          lib.types.submodule {
            options = {
              header = lib.mkOption {
                type = lib.types.str;
                description = "HMAC signature header name.";
              };
              algorithm = lib.mkOption {
                # Enum, not str: the runtime verifier only implements sha256 and
                # fails closed on anything else. Reject it at eval time instead.
                type = lib.types.enum [ "sha256" ];
                default = "sha256";
                description = "HMAC algorithm (sha256 in v1).";
              };
              prefix = lib.mkOption {
                type = lib.types.str;
                default = "";
                description = "Prefix stripped from the header value before compare (e.g. sha256=).";
              };
              message = lib.mkOption {
                type = lib.types.str;
                default = "{{body}}";
                description = "Mustache template over headers, query, payload, and raw body.";
              };
              timestamp = lib.mkOption {
                type = lib.types.nullOr (
                  lib.types.submodule {
                    options = {
                      header = lib.mkOption {
                        type = lib.types.str;
                        description = "Header with the time of signing in Unix seconds. `message` must sign it.";
                      };
                      toleranceSeconds = lib.mkOption {
                        type = lib.types.ints.positive;
                        default = 300;
                        description = "Largest accepted difference from the runtime's clock, in either direction.";
                      };
                    };
                  }
                );
                default = null;
                description = "Refuse a request signed too long ago. Unset accepts a signature of any age.";
              };
            };
          }
        );
        default = null;
        description = "Optional HMAC verification config.";
      };
    };

    routes = lib.mkOption {
      type = lib.types.listOf (
        lib.types.submodule {
          options.path = lib.mkOption {
            type = lib.types.str;
            description = "Route suffix under /v1/agents/:agent/.";
          };
        }
      );
      default = [ ];
      description = "HTTP route suffixes this provider mounts.";
    };

    kinds = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule {
          options = {
            match = {
              headers = lib.mkOption {
                type = lib.types.attrsOf matchValueType;
                default = { };
                description = "Header names (case-insensitive) to string or list match values.";
              };
              payload = lib.mkOption {
                type = lib.types.attrsOf matchValueType;
                default = { };
                description = "JSON path keys to string or list match values.";
              };
            };

            dedup = {
              header = lib.mkOption {
                type = lib.types.nullOr lib.types.str;
                default = null;
                description = "Dedup key from a request header when present.";
              };
              payload = lib.mkOption {
                type = lib.types.nullOr lib.types.str;
                default = null;
                description = "Dedup key from a JSON path when header dedup is absent.";
              };
            };

            respond = lib.mkOption {
              type = lib.types.nullOr (
                lib.types.submodule {
                  options = {
                    contentType = lib.mkOption {
                      type = lib.types.str;
                      default = "text/plain";
                      description = "Response Content-Type when this kind matches.";
                    };
                    body = lib.mkOption {
                      type = lib.types.str;
                      description = "Mustache response body; stops trigger dispatch when set.";
                    };
                  };
                }
              );
              default = null;
              description = "Immediate HTTP response for this kind (e.g. Slack URL verification).";
            };
          };
        }
      );
      default = { };
      description = "Named event kinds with match, dedup, and optional respond rules.";
    };

    _validated = lib.mkOption {
      type = lib.types.bool;
      internal = true;
      visible = false;
      default = true;
      apply =
        v:
        if config.auth.header != null || config.auth.hmac != null then
          v
        else
          throw "triggerProvider.auth: at least one of header or hmac must be set.";
    };
  };
}

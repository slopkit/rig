# Pure agent option declarations (no devenv config).
# Shared by devenv integration (`default.nix`) and `kit-eval.nix`.
{ lib }:
let
  layerType = import ./layer.nix { inherit lib; };
in
{
  options.agent = {
    name = lib.mkOption {
      type = lib.types.str;
      default = "default";
      description = "Agent identity.";
    };

    description = lib.mkOption {
      type = lib.types.str;
      default = "";
      description = "What this agent is for.";
    };

    layers = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule layerType);
      default = { };
      description = "Available layers (enable via stack / profiles).";
    };

    stack = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = ''
        Ordered layer names composing this agent (like Docker layers).
        Earlier layers are the base; later layers override on conflict.
      '';
    };

    dir = lib.mkOption {
      type = lib.types.str;
      default = ".agent";
      description = "Output directory for materialized agent artifacts.";
    };
  };
}

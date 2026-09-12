# Shared by devenv integration (`default.nix`) and engine `lib.evalKit`.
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

    avatar = lib.mkOption {
      type = lib.types.str;
      default = "";
      description = "Public HTTPS URL for this agent's avatar. Empty falls back to assets/avatars/avatar-<name>.png or a generated SVG.";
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

    triggers = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule (import ./trigger.nix));
      default = { };
      description = "Agent-level triggers. Applied after the layer stack (later name wins).";
    };

    disableNativeTools = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "If true, deny built-in harness tools and allow only collected layer tools. Combined with any layer `disableNativeTools` (OR).";
    };
  };
}

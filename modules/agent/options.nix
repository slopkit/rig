# Shared by devenv integration (`default.nix`) and engine `lib.eval`.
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

    compose = lib.mkOption {
      type = lib.types.listOf lib.types.anything;
      default = [ ];
      description = "Ordered layer modules composing this agent.";
    };

    dir = lib.mkOption {
      type = lib.types.str;
      default = ".agent";
      description = "Output directory for materialized agent artifacts.";
    };

    triggers = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule (import ./trigger.nix));
      default = { };
      description = "Agent-level triggers. Applied after the layer compose (later name wins).";
    };

    disableNativeTools = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "If true, deny built-in harness tools and allow only collected layer tools. Combined with any layer `disableNativeTools` (OR).";
    };

    services = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule (import ./service.nix { inherit lib; }));
      default = { };
      description = "Agent-level service overlay. Merged onto collected layer services after compose (env union, later non-null command/ready/work win).";
    };
  };
}

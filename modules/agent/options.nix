# Shared by devenv integration (`default.nix`) and engine `lib.eval`.
{ lib }:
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

    publish = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Include this agent in catalog-wide publishing (`rig publish --all`).
        Set false for an agent the pipeline's machines cannot build, usually
        because it composes a layer that set `agent.layers.<name>.publish =
        false`. `rig publish <agent>@<tag>` still publishes it by name.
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
      description = "Agent-level triggers. Applied after the layer compose (later name wins).";
    };

    disableNativeTools = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "If true, deny built-in harness tools and allow only collected layer tools. Combined with any layer `disableNativeTools` (OR).";
    };

    models = lib.mkOption {
      type = lib.types.submodule (import ./model.nix);
      default = { };
      description = "Agent-level model settings, applied after the layer compose: a set default, effort or cacheLifetime wins, and a provider replaces the layers' provider of the same id.";
    };

    conversation = {
      autoCompact = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Let the harness summarize a long conversation on its own. Set false when the whole transcript must stay as sent; a full context window then fails the turn. Only OpenCode maps it.";
      };
      generateTitle = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Let the harness ask the model for a conversation title, an extra model call per session. Only OpenCode maps it.";
      };
    };

    services = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule (import ./service.nix { inherit lib; }));
      default = { };
      description = "Agent-level service overlay. Merged onto collected layer services after compose (env union, later non-null command/ready/work win).";
    };

    tty = lib.mkOption {
      type = lib.types.nullOr (lib.types.submodule (import ./tty.nix { inherit lib; }));
      default = null;
      description = "Agent-level terminal surface. Replaces the one the compose collected.";
    };

    home = lib.mkOption {
      type = lib.types.nullOr (lib.types.submodule (import ./home.nix { inherit lib; }));
      default = null;
      description = "Agent-level personal-home declaration. Replaces the one the compose collected.";
    };

    contextEnv = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = { };
      description = "Agent-level overlay of context→env mappings. Merged over the layer mappings (later wins).";
    };

    lifecycle = {
      idleTimeoutMs = lib.mkOption {
        type = lib.types.ints.unsigned;
        default = 900000;
        description = "Archive an idle session after this many milliseconds without a turn. 0 never archives it.";
      };
      recycleAfterMs = lib.mkOption {
        type = lib.types.ints.unsigned;
        default = 82800000;
        description = "Recycle an archived session after this many milliseconds parked. 0 never recycles it.";
      };
      retentionMs = lib.mkOption {
        type = lib.types.ints.unsigned;
        default = 0;
        description = "Delete an ended session (state, transcript and logs, no tombstone) this many milliseconds after its last turn. 0 leaves it to the runtime's RIG_RECYCLE_RETENTION_MS and RIG_TRANSCRIPT_RETENTION_MS.";
      };
      persistentHome = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = "Recycle keeps the session home (processes and the Nix overlay still go). For a home that is the user's workspace (`agent.home`).";
      };
      keepPaths = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Home-relative files/dirs preserved on recycle, unioned with every layer's keepPaths.";
      };
    };
  };
}

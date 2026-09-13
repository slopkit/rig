# Trigger behavior — subscribes to a provider kind with a prompt or handler.
{ config, lib, ... }:
{
  options = {
    provider = lib.mkOption {
      type = lib.types.str;
      description = "Provider id naming a triggerProvider on the stack.";
    };

    kind = lib.mkOption {
      type = lib.types.str;
      description = "Provider kind id to match incoming webhook events.";
    };

    prompt = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "Mustache prompt file (harness path).";
    };

    handler = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "TypeScript handler script (supervisor spawn, no model).";
    };

    session = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Mustache session name (payload/headers/query/body). Empty/null → agent image name.";
    };

    _validated = lib.mkOption {
      type = lib.types.bool;
      internal = true;
      visible = false;
      default = true;
      apply = v:
        if (config.prompt != null) != (config.handler != null) then
          v
        else
          throw "trigger: exactly one of prompt or handler must be set.";
    };
  };
}

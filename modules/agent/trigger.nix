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
  };

  config.assertions = [
    {
      assertion = (config.prompt != null) != (config.handler != null);
      message = "trigger: exactly one of prompt or handler must be set.";
    }
  ];
}

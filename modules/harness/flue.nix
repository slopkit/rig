# Flue harness — warm service contract. The flue *layer* owns services.flue;
# composing layers/agents set FLUE_AGENT_MODULE (and optional FLUE_DB_MODULE)
# via services.flue.env. This module writes harness.json + skill links.
{ lib }:
{
  agent,
  hooks,
  models,
  ...
}:
let
  # Materialize applies every harness module to every agent, so this one must
  # stay inert unless the agent actually composes the flue layer.
  enabled = lib.elem "flue" agent.compose;

  # Portable hook ids the warm flue-agent-server can honor. `tool.before`
  # cannot block at the harness level with the current Flue API (a blocking
  # pre-tool hook needs an agent-module sandbox tool wrapper), so it is
  # deliberately unsupported and skipped rather than faked.
  supportedHooks = [
    "tool.after"
    "session.start"
    "session.idle"
    "prompt.submit"
  ];
  portableHooks = map (h: {
    hook = h.id;
    layer = h.layer;
    command = h.command;
  }) (lib.filter (h: lib.elem h.id supportedHooks) hooks);

  harnessJson =
    builtins.toJSON (
      {
        mode = "service";
        privileged = lib.elem "harness:flue" (agent.secretGuard.privileged or [ ]);
      }
      # The composed default model (`models.default`) reaches the agent as
      # `FLUE_MODEL`: the service reads this and agent modules resolve it, so a
      # layer sets the model instead of the agent module hardcoding one.
      // lib.optionalAttrs (models.default != null) { model = models.default; }
      # Composed layer providers (`models.providers`). The service registers the
      # `openai-compatible` ones with Flue's Pi registry, so a layer's model ids
      # (e.g. `deepseek-chat`) resolve without a matching built-in catalog entry.
      // lib.optionalAttrs (models.providers != { }) { providers = models.providers; }
      // lib.optionalAttrs (portableHooks != [ ]) { hooks = portableHooks; }
    )
    + "\n";
in
{
  name = "flue";
  files = lib.optionalAttrs enabled {
    "harness.json" = harnessJson;
  };
  skillLinks = lib.optionals enabled [
    ".flue/skills"
  ];
}

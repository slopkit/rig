# Flue harness — warm service contract. The flue *layer* owns services.flue;
# composing layers/agents set FLUE_AGENT_MODULE (and optional FLUE_DB_MODULE)
# via services.flue.env. This module only writes harness.json + skill links.
{ lib }:
{ agent, skills, hooks, models }:
let
  # Materialize applies every harness module to every agent, so this one must
  # stay inert unless the agent actually composes the flue layer.
  enabled = lib.elem "flue" agent.compose;

  harnessJson = builtins.toJSON {
    mode = "service";
    privileged = lib.elem "harness:flue" (agent.secretGuard.privileged or [ ]);
  } + "\n";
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

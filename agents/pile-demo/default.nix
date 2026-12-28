# Agent: pile demo — OpenCode in a Pile Thread, on a free OpenRouter model.
{ layers, ... }:
{
  agent = {
    name = "pile-demo";
    description = "Demonstrates the pile layer: git, the Thread's tools and snapshots around tool calls, on OpenCode with OpenRouter's free GLM 5.3.";
    compose = [
      layers.shell
      layers.pile
      layers.opencode
      layers.openrouter
    ];
    # Here, not in the openrouter layer: a layer default would move every
    # agent that composes openrouter.
    models.default = "openrouter/z-ai/glm-5.3:free";
  };
}

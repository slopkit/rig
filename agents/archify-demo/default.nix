# Agent: archify demo — OpenCode with the archify layer on a free OpenRouter model.
{ layers, ... }:
{
  agent = {
    name = "archify-demo";
    description = "Demonstrates the archify layer: explain a branch from its code with an offline diagram pack, on OpenCode with OpenRouter's free GLM 5.3.";
    compose = [
      layers.archify
      layers.opencode
      layers.openrouter
    ];
    # Here, not in the openrouter layer: a layer default would move every
    # agent that composes openrouter.
    models.default = "openrouter/z-ai/glm-5.3:free";
  };
}

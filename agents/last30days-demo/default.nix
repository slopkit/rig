# Agent: last30days demo — OpenCode with the last30days layer on a free OpenRouter model.
{ layers, ... }:
{
  agent = {
    name = "last30days-demo";
    description = "Demonstrates the last30days layer: what people said about a topic in the last 30 days, on OpenCode with OpenRouter's free GLM 5.3.";
    compose = [
      layers.last30days
      layers.opencode
      layers.openrouter
    ];
    # Here, not in the openrouter layer: a layer default would move every
    # agent that composes openrouter.
    models.default = "openrouter/z-ai/glm-5.3:free";
  };
}

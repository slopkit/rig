# Agent: ponytail demo — OpenCode with the ponytail skills on a free OpenRouter model.
{ layers, ... }:
{
  agent = {
    name = "ponytail-demo";
    description = "Demonstrates the ponytail layer: smallest-change coding and checklist reviews, on OpenCode with OpenRouter's free GLM 5.3.";
    compose = [
      layers.ponytail
      layers.opencode
      layers.openrouter
      layers.python
    ];
    # Here, not in the openrouter layer: a layer default would move every
    # agent that composes openrouter.
    models.default = "openrouter/z-ai/glm-5.3:free";
  };
}

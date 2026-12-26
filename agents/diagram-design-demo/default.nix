# Agent: diagram-design demo — OpenCode with the diagram-design layer on a free OpenRouter model.
{ layers, ... }:
{
  agent = {
    name = "diagram-design-demo";
    description = "Demonstrates the diagram-design layer: draw, check and export a diagram, on OpenCode with OpenRouter's free GLM 5.3.";
    compose = [
      layers."diagram-design"
      layers.opencode
      layers.openrouter
    ];
    # Here, not in the openrouter layer: a layer default would move every
    # agent that composes openrouter.
    models.default = "openrouter/z-ai/glm-5.3:free";
  };
}

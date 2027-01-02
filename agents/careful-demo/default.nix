# Agent: careful demo — OpenCode with the careful layer on a free OpenRouter model.
{ layers, ... }:
{
  agent = {
    name = "careful-demo";
    description = "Demonstrates the careful layer: destructive shell commands blocked with a reason, on OpenCode with OpenRouter's free GLM 5.3.";
    compose = [
      layers.git
      layers.careful
      layers.opencode
      layers.openrouter
    ];
    # Here, not in the openrouter layer: a layer default would move every
    # agent that composes openrouter.
    models.default = "openrouter/z-ai/glm-5.3:free";
  };
}

# Agent: rea demo — OpenCode with the rea layer on a free OpenRouter model.
{ layers, ... }:
{
  agent = {
    name = "rea-demo";
    description = "Demonstrates the rea layer: reverse engineer a fixture binary offline with REA, Ghidra and the reverse-engineer-anything skill, on OpenCode with OpenRouter's free GLM 5.3.";
    compose = [
      layers.rea
      layers."rea-demo-fixture"
      layers.opencode
      layers.openrouter
    ];
    # Here, not in the openrouter layer: a layer default would move every
    # agent that composes openrouter.
    models.default = "openrouter/z-ai/glm-5.3:free";
  };
}

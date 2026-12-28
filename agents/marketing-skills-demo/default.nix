# Agent: marketing-skills-demo — the marketing-skills layer on OpenCode + OpenRouter.
{ layers, ... }:
{
  agent = {
    name = "marketing-skills-demo";
    description = "Demonstrates the marketing-skills layer: product context, page copy, SEO audit, schema and launch method.";
    compose = [
      layers."marketing-skills"
      layers.opencode
      layers.openrouter
    ];
    models.default = "openrouter/z-ai/glm-5.3:free";
  };
}

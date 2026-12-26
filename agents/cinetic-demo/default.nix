# Agent: cinetic-demo — builds and checks a product launch film with the cinetic skill.
{ lib, layers, ... }:
{
  agent = {
    name = "cinetic-demo";
    description = "Remotion launch-film demo agent: cinetic skills, kit toolchain, headless browser, OpenCode, OpenRouter.";
    compose = [
      layers.cinetic
      layers.opencode
      layers.openrouter
    ];
    models.default = "openrouter/z-ai/glm-5.3:free";
  };
}

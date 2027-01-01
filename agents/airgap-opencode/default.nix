# Agent: airgap-opencode — OpenCode on DeepSeek for testing prompts.
# `layers/airgap-base` says what it is cut off from.
{ layers, ... }:
{
  agent = {
    name = "airgap-opencode";
    description = "Bare DeepSeek model in OpenCode for testing prompts: no tools, no system prompt, nothing but what you type.";
    compose = [
      layers.opencode
      layers.deepseek
      layers."airgap-base"
    ];
  };
}

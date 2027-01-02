# Agent: airgap-claude — Claude Code for testing prompts.
# `layers/airgap-base` says what it is cut off from.
{ layers, ... }:
{
  agent = {
    name = "airgap-claude";
    description = "Bare Claude model in Claude Code for testing prompts: no tools, no system prompt, nothing but what you type.";
    compose = [
      layers."claude-code"
      layers."airgap-base"
    ];
  };
}

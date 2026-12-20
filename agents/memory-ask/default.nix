# Agent: memory-ask — answers one question about an agent's memory.
#
# The memory layer's `ask` tool creates one of these sessions per question
# and sends it a single prompt: the asking session's whole memory (`mem dump`)
# and the question. It answers from that text alone, so it gets no tools:
# `disableNativeTools` denies every OpenCode tool (a `"*"` deny rule, shell,
# files and web included), and it composes no layer that adds one back.
{ lib, layers, ... }:
{
  agent = {
    name = "memory-ask";
    description = "Answers one question from a memory dump in its prompt. No tools.";
    compose = [ layers.opencode layers.deepseek ];
    disableNativeTools = true;
  };
}

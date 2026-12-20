# Layer: memory — memory-services (the mem service and `ask`) wired into Flue.
# Flue reaches the mem service at MEM_MCP_URL and `ask` at MEM_ASK_MCP_URL;
# the runtime rebinds both addresses per session. See
# layers/memory-services/default.nix for the store, the env the agent sets and
# what `ask` needs.
{ layers, ... }:
{
  description = "Agent memory for Flue: the mem service over MCP, and `ask`, answered by a shared memory-ask session that has read the whole memory.";
  compose = [
    layers.memory-services
    layers.flue
  ];

  services.mem.env.MEM_HARNESS = "flue";

  services.flue.env = {
    MEM_MCP_URL = "http://127.0.0.1:7341/mcp";
    MEM_ASK_MCP_URL = "http://127.0.0.1:7343/mcp";
  };
}

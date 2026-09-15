{ layers, ... }:
{
  agent.name = "notes";
  agent.compose = [ layers.notes ];
}

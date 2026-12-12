{
  description = "rig layer: hunt — hunt CLI, node/bun Step Host runtimes, agent-browser, and the hunt skill";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

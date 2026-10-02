{
  description = "rig layer: secret-guard — fake secrets in the agent, swap at exec";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

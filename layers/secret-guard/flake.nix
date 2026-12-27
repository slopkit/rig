{
  description = "rig layer: secret-guard — fake secrets in the agent, swap at exec";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

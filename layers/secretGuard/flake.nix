{
  description = "rig layer: secretGuard — fake secrets in the agent, swap at exec";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

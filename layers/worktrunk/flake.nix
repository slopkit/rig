{
  description = "rig layer: worktrunk — wt, the upstream skill, and a raw git worktree guard";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

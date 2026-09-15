{
  description = "rig layer: github-triggers — GitHub webhook trigger provider";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

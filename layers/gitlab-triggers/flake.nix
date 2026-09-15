{
  description = "rig layer: gitlab-triggers — GitLab webhook trigger provider";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

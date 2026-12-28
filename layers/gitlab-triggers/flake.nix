{
  description = "rig layer: gitlab-triggers — GitLab webhook trigger provider";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

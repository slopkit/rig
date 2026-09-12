{
  description = "rig layer: gitlab-triggers — GitLab webhook trigger provider";
  outputs = { self, ... }: {
    kitLayers.gitlab-triggers = import ./default.nix;
    kitLayerMeta.gitlab-triggers = {
      name = "gitlab-triggers";
      description = "GitLab webhook trigger provider: token header auth and X-Gitlab-Event kinds.";
      depends = [ ];
    };
  };
}

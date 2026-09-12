{
  description = "rig layer: github-triggers — GitHub webhook trigger provider";
  outputs = { self, ... }: {
    kitLayers.github-triggers = import ./default.nix;
    kitLayerMeta.github-triggers = {
      name = "github-triggers";
      description = "GitHub webhook trigger provider: HMAC x-hub-signature-256 auth and X-GitHub-Event kinds.";
      depends = [ ];
    };
  };
}

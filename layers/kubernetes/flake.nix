{
  description = "rig layer: kubernetes — kubectl, helm, kustomize, k9s";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

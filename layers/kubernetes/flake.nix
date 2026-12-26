{
  description = "rig layer: kubernetes — kubectl, helm, kustomize, k9s";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

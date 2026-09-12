{
  description = "rig layer: secretGuard — fake secrets in the agent, swap at exec";
  outputs = { self, ... }: {
    kitLayers.secretGuard = import ./default.nix;
    kitLayerMeta.secretGuard = {
      name = "secretGuard";
      description = "Fake SecretSpec values in the agent; swap reals at exec and OpenSSL write.";
      depends = [ ];
    };
  };
}

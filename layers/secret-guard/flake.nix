{
  description = "rig layer: secret-guard — fake secrets in the agent, swap at exec";
  outputs = { self, ... }: {
    kitLayers.secret-guard = import ./default.nix;
    kitLayerMeta.secret-guard = {
      name = "secret-guard";
      description = "Fake SecretSpec values in the agent; swap reals at exec and OpenSSL write.";
      depends = [ ];
    };
  };
}

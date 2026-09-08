{
  description = "rig layer: git-ssh — git + openssh; key via secretspec";
  outputs = { self, ... }: {
    kitLayers."git-ssh" = import ./default.nix;
    kitLayerMeta."git-ssh" = {
      name = "git-ssh";
      description = "Git with SSH private key secret.";
      depends = [ "git" ];
    };
  };
}

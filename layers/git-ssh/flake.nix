{
  description = "rig layer: git-ssh — git + openssh; key via secretspec";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

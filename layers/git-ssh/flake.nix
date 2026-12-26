{
  description = "rig layer: git-ssh — git + openssh; key via secretspec";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

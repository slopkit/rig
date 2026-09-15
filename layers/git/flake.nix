{
  description = "rig layer: git — VCS tooling for forge layers";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

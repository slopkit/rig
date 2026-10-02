{
  description = "rig layer: containers — docker CLI and podman";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

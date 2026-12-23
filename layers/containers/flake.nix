{
  description = "rig layer: containers — docker CLI and podman";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

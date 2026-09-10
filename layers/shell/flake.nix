{
  description = "rig layer: shell — bashInteractive for shell PTY";
  outputs = { self }: {
    kitLayers.shell = import ./default.nix;
    kitLayerMeta.shell = {
      name = "shell";
      description = "Interactive bash for rig shell.";
    };
  };
}

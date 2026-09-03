{
  description = "kit layer: shell — bashInteractive for attach PTY";
  outputs = { self }: {
    kitLayers.shell = import ./default.nix;
    kitLayerMeta.shell = {
      name = "shell";
      description = "Interactive bash for kit attach.";
    };
  };
}

{
  description = "kit layer: shell — bashInteractive for attach PTY via packages";
  outputs = { self }: {
    kitLayers.shell = import ./default.nix;
    kitLayerMeta.shell = {
      name = "shell";
      description = "Interactive bash for kit attach (packages → materialize PATH).";
    };
  };
}

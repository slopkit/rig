{
  description = "kit layer: shell — attach PTY interactive shell";
  outputs = { self, ... }: {
    kitLayers.shell = import ./default.nix;
    kitLayerMeta.shell = {
      name = "shell";
      description = "Interactive shell for kit attach PTY.";
      depends = [ ];
    };
  };
}

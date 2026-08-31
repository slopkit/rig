{
  description = "kit layer: shell — bashInteractive + Python demo (packages + mkIf languages)";
  outputs = { self }: {
    kitLayers.shell = import ./default.nix;
    kitLayerMeta.shell = {
      name = "shell";
      description = "Interactive bash for kit attach; Python via packages + devenv languages.";
    };
  };
}

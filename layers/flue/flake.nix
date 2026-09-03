{
  description = "kit layer: flue — Node 26 for Flue agents";
  outputs = { self, ... }: {
    kitLayers.flue = import ./default.nix;
    kitLayerMeta.flue = {
      name = "flue";
      description = "Node 26 + Flue CLI target for in-session `flue run`.";
      depends = [ ];
    };
  };
}

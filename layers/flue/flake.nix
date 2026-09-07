{
  description = "kit layer: flue — Node 26, @flue, and the warm session service";
  outputs = { self, ... }: {
    kitLayers.flue = import ./default.nix;
    kitLayerMeta.flue = {
      name = "flue";
      description = "Node 26 + Flue runtime and the warm `flue-agent-server` session service.";
      depends = [ ];
    };
  };
}

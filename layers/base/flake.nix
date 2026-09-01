{
  description = "kit layer: base — shared agent runtime conventions";
  outputs = { self, ... }: {
    kitLayers.base = import ./default.nix;
    kitLayerMeta.base = {
      name = "base";
      description = "Shared agent runtime: jq, curl, and agentfile conventions.";
      image = "repo.slopkit.dev/base:latest";
      depends = [ ];
    };
  };
}

{
  description = "kit layer: unslop — pstack skill (pinned)";
  outputs = { self, ... }: {
    kitLayers.unslop = import ./default.nix;
    kitLayerMeta.unslop = {
      name = "unslop";
      description = "pstack unslop skill via fetchFromGitHub.";
      depends = [ ];
    };
  };
}

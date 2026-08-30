{
  description = "kit layer: git — VCS tooling for forge layers";
  outputs = { self, ... }: {
    kitLayers.git = import ./default.nix;
    kitLayerMeta.git = {
      name = "git";
      description = "Git CLI and base VCS conventions.";
      depends = [ "base" ];
    };
  };
}

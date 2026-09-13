{
  description = "rig layer: opencode — OpenCode CLI and ACP session service";
  outputs = { self, ... }: {
    kitLayers.opencode = import ./default.nix;
    kitLayerMeta.opencode = {
      name = "opencode";
      description = "OpenCode CLI, vendor config, and the warm ACP session service.";
      depends = [ ];
    };
  };
}

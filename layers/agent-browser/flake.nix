{
  description = "rig layer: agent-browser — CLI and skills; depends on chromium";
  outputs = { self, ... }: {
    kitLayers.agent-browser = import ./default.nix;
    kitLayerMeta.agent-browser = {
      name = "agent-browser";
      description = "agent-browser CLI plus skills extracted at layer build from the installed binary.";
      depends = [ "chromium" ];
    };
  };
}

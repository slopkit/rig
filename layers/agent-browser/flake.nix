{
  description = "kit layer: agent-browser — CLI, Chromium, and skills from `agent-browser skills get`";
  outputs = { self, ... }: {
    kitLayers.agent-browser = import ./default.nix;
    kitLayerMeta.agent-browser = {
      name = "agent-browser";
      description = "agent-browser CLI plus skills extracted at layer build from the installed binary.";
      depends = [ ];
    };
  };
}

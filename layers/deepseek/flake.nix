{
  description = "kit layer: deepseek — OpenCode provider + API key secret";
  outputs = { self, ... }: {
    kitLayers.deepseek = import ./default.nix;
    kitLayerMeta.deepseek = {
      name = "deepseek";
      description = "DeepSeek for OpenCode; secretspec DEEPSEEK_API_KEY.";
      depends = [ ];
    };
  };
}

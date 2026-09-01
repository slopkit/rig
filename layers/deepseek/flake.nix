{
  description = "kit layer: deepseek — model provider + API key secret";
  outputs = { self, ... }: {
    kitLayers.deepseek = import ./default.nix;
    kitLayerMeta.deepseek = {
      name = "deepseek";
      description = "DeepSeek model provider; secretspec DEEPSEEK_API_KEY.";
      depends = [ ];
    };
  };
}

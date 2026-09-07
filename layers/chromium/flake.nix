{
  description = "kit layer: chromium — slim Chromium package for browser agents";
  outputs = { self, ... }: {
    kitLayers.chromium = import ./default.nix;
    kitLayerMeta.chromium = {
      name = "chromium";
      description = "Chromium browser with a trimmed GStreamer dependency closure.";
      depends = [ ];
    };
  };
}

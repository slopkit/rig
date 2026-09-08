{
  description = "rig layer: chromium — slim Chromium package for browser agents";
  outputs = { self, ... }: {
    kitLayers.chromium = import ./default.nix;
    kitLayerMeta.chromium = {
      name = "chromium";
      description = "Chromium with slim GStreamer deps; en-US locales only, no Vulkan validation layer.";
      depends = [ ];
    };
  };
}

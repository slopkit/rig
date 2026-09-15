{
  description = "rig layer: chromium — slim Chromium package for browser agents";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

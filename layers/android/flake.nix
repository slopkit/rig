{
  description = "rig layer: android — adb and fastboot";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

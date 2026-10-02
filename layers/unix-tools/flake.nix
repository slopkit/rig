{
  description = "rig layer: unix-tools — general Unix CLI utilities";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

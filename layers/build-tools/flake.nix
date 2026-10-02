{
  description = "rig layer: build-tools — make, gcc, pkg-config, shellcheck, shfmt";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

{
  description = "rig layer: build-tools — make, gcc, pkg-config, shellcheck, shfmt";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

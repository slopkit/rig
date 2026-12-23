{
  description = "rig layer: fhs-loader — nix-ld at the FHS dynamic loader path for prebuilt glibc binaries";
  outputs = _: {
    layer = import ./default.nix;
  };
}

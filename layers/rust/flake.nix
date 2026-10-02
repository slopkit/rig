{
  description = "rig layer: rust — Rust toolchain";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

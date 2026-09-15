{
  description = "rig layer: shell — bashInteractive for shell PTY";
  outputs = { self }: {
    layer = import ./default.nix;
  };
}

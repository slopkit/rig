{
  description = "rig layer: agent-browser — CLI and skills; depends on chromium";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

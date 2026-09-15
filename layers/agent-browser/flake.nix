{
  description = "rig layer: agent-browser — CLI and skills; depends on chromium";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

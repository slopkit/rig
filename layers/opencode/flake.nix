{
  description = "rig layer: opencode — OpenCode CLI and ACP session service";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

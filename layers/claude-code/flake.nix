{
  description = "rig layer: claude-code — Claude Code CLI and ACP session service";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

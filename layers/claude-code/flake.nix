{
  description = "rig layer: claude-code — Claude Code CLI and ACP session service";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

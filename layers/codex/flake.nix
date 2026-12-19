{
  description = "rig layer: codex — Codex CLI and codex-acp session service";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

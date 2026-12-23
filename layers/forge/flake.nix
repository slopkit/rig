{
  description = "rig layer: forge — GitHub CLI, GitLab CLI, Jujutsu";
  outputs = { ... }: {
    layer = import ./default.nix;
  };
}

{
  description = "rig layer: forge — GitHub CLI, GitLab CLI, Jujutsu";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

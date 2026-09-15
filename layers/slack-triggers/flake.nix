{
  description = "rig layer: slack-triggers — Slack webhook trigger provider";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}

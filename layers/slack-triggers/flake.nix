{
  description = "rig layer: slack-triggers — Slack webhook trigger provider";
  outputs = { self, ... }: {
    kitLayers.slack-triggers = import ./default.nix;
    kitLayerMeta.slack-triggers = {
      name = "slack-triggers";
      description = "Slack webhook trigger provider: HMAC v0 auth and event kinds.";
      depends = [ ];
    };
  };
}

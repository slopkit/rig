{
  description = "rig layer: slack-mention-reactions — eyes emoji on Slack app_mention";
  outputs = { self, ... }: {
    kitLayers.slack-mention-reactions = import ./default.nix;
    kitLayerMeta.slack-mention-reactions = {
      name = "slack-mention-reactions";
      description = "Slack app_mention behavior: react with the eyes emoji via reactions.add.";
      depends = [ "slack-triggers" ];
    };
  };
}

{
  description = "rig layer: slackChat — OpenCode tool slack-send-message";
  outputs = { self, ... }: {
    kitLayers.slackChat = import ./default.nix;
    kitLayerMeta.slackChat = {
      name = "slackChat";
      description = "Slack reply tool slack-send-message (OpenCode custom tool, not MCP).";
      depends = [ "slack-mention-reactions" ];
    };
  };
}

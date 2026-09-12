# Slack mention reactions — eyes emoji behavior on app_mention.
# Depends on slack-triggers for the slack provider + app_mention kind.
{ lib, ... }:
{
  agent.layers.slack-mention-reactions = {
    enable = lib.mkDefault false;
    description = "Slack app_mention behavior: react with the eyes emoji via reactions.add.";
    depends = [ "slack-triggers" ];

    secretspec = ./secretspec.toml;

    sandbox = {
      network.allow = [
        { domain = "slack.com"; }
        { domain = "*.slack.com"; }
      ];
    };

    triggers.eyes = {
      provider = "slack";
      kind = "app_mention";
      handler = ./eyes.ts;
    };
  };
}

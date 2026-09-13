# Slack mention reactions — eyes emoji behavior on app_mention.
# Depends on slack-triggers for the slack provider + app_mention kind.
{ lib, ... }:
{
  agent.layers.slack-mention-reactions = {
    enable = lib.mkDefault false;
    description = "Slack app_mention behavior: react with the eyes emoji via reactions.add.";
    depends = [ "slack-triggers" ];

    secrets.SLACK_BOT_TOKEN = {
      description = "Slack bot OAuth token used by the eyes handler to call reactions.add";
      required = true;
      secret = true;
    };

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
      session = "{{payload.team_id}}-{{payload.event.channel}}";
    };
  };
}

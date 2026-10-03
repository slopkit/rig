# Slack mention reactions — eyes emoji behavior on app_mention.
# Depends on slack-triggers for the slack provider + app_mention kind.
{ lib, pkgs, layers, ... }:
{
    description = "Slack app_mention behavior: react with the eyes emoji via reactions.add.";
  compose = [ layers."slack-triggers" ];

    # QuickJS runs the small JS handler inside the session sandbox.
    packages = [ pkgs.quickjs ];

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
      handler = ./eyes.js;
      command = [ "qjs" "./triggers/handlers/eyes.js" ];
      session = "{{payload.team_id}}-{{payload.event.channel}}";
    };
}

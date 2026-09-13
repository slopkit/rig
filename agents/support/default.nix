# Support agent — Slack mention triggers eyes + a brief harness prompt.
{ lib, ... }:
{
  agent = {
    name = "support";
    description = "Support agent: reacts to Slack mentions with eyes and replies briefly.";
    stack = [ "slack-triggers" "slack-mention-reactions" ];
    layers = {
      slack-triggers.enable = true;
      slack-mention-reactions.enable = true;
    };

    triggers.mention = {
      provider = "slack";
      kind = "app_mention";
      prompt = ./prompts/mention.md;
      session = "{{payload.team_id}}-{{payload.event.channel}}";
    };
  };
}

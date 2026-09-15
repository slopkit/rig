# Support agent — Slack mention triggers eyes + a brief harness prompt.
{ lib, layers, ... }:
{
  agent = {
    name = "support";
    description = "Support agent: reacts to Slack mentions with eyes and replies briefly.";
    compose = [ layers."slack-triggers" layers."slack-mention-reactions" ];

    triggers.mention = {
      provider = "slack";
      kind = "app_mention";
      prompt = ./prompts/mention.md;
      session = "{{payload.team_id}}-{{payload.event.channel}}";
    };
  };
}

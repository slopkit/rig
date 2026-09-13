# Slack conversation agent — eyes on mention, reply only via slack-send-message.
{ lib, ... }:
{
  agent = {
    name = "slack-agent";
    description = "Slack conversation agent: eyes on mention, replies only via slack-send-message.";
    stack = [ "secretGuard" "opencode" "deepseek" "slack-triggers" "slack-mention-reactions" "slackChat" ];
    disableNativeTools = true;
    layers = {
      secretGuard.enable = true;
      opencode.enable = true;
      deepseek.enable = true;
      slack-triggers.enable = true;
      slack-mention-reactions.enable = true;
      slackChat.enable = true;
    };

    triggers.mention = {
      provider = "slack";
      kind = "app_mention";
      prompt = ./prompts/mention.md;
      session = "{{payload.team_id}}-{{payload.event.channel}}";
    };
  };
}

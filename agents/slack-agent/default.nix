# Slack conversation agent — eyes on mention, reply only via slack-send-message.
{ lib, layers, ... }:
{
  agent = {
    name = "slack-agent";
    description = "Slack conversation agent: eyes on mention, replies only via slack-send-message.";
    compose = [ layers."secret-guard" layers.opencode layers.deepseek layers."slack-triggers" layers."slack-mention-reactions" layers."slack-chat" ];
    disableNativeTools = true;

    triggers.mention = {
      provider = "slack";
      kind = "app_mention";
      prompt = ./prompts/mention.md;
      session = "{{payload.team_id}}-{{payload.event.channel}}";
    };
  };
}

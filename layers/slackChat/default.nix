# Slack chat — OpenCode tool slack.send-message (chat.postMessage). Not MCP.
{ lib, ... }:
{
  agent.layers.slackChat = {
    enable = lib.mkDefault false;
    description = "Slack reply tool slack.send-message (OpenCode custom tool, not MCP).";
    depends = [ "slack-mention-reactions" ];

    tools."slack.send-message" = {
      description = "Send a Slack message to a channel or thread via chat.postMessage.";
      source = ./send-message.ts;
    };

    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
  };
}

# What the harness does around a conversation. Layers and agents set the same
# options; unset (null) leaves the value to the rest of the composition.
{ lib, ... }:
{
  options = {
    autoCompact = lib.mkOption {
      type = lib.types.nullOr lib.types.bool;
      default = null;
      description = "Let the harness summarize a long conversation on its own (on when nothing sets it). Set false when the whole transcript must stay as sent; a full context window then fails the turn. OpenCode and Claude Code map it.";
    };
    generateTitle = lib.mkOption {
      type = lib.types.nullOr lib.types.bool;
      default = null;
      description = "Let the harness ask the model for a conversation title, an extra model call per session (on when nothing sets it). OpenCode and Claude Code map it.";
    };
    systemPrompt = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Send the model this text instead of everything the harness puts before the conversation: its own prompt, AGENTS.md and CLAUDE.md files, skill and MCP guidance, date and paths. An empty string sends none. Unset keeps the harness's. OpenCode and Claude Code map it; what Claude Code still sends is in docs/architecture/layers.md.";
    };
  };
}

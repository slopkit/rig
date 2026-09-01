# Claude Code harness — project skills + settings.json hooks from native entities.
{ lib }:
{ agent, skills, hooks, models }:
let
  # Portable kit hook id → Claude Code hook event name.
  claudeEvent = {
    "tool.before" = "PreToolUse";
    "tool.after" = "PostToolUse";
    "prompt.submit" = "UserPromptSubmit";
    "session.start" = "SessionStart";
    "session.idle" = "Stop";
    "session.end" = "SessionEnd";
    "permission.ask" = "PermissionRequest";
  };

  grouped = lib.foldl'
    (acc: h:
      let
        ev = claudeEvent.${h.id} or null;
      in
      if ev == null then acc
      else
        acc // {
          ${ev} = (acc.${ev} or [ ]) ++ [{
            matcher = "*";
            hooks = [{
              type = "command";
              command = h.command;
            }];
          }];
        }
    )
    { }
    hooks;

  settingsJson = builtins.toJSON { hooks = grouped; } + "\n";
in
{
  name = "claude";
  files = {
    ".claude/settings.json" = settingsJson;
  };
  skillLinks = [
    ".claude/skills"
  ];
}

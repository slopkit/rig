# Careful layer: gstack's destructive-command check as an always-on
# `tool.before` hook. Every upstream `ask` or `deny` becomes a deny with the
# upstream reason followed by the ask-a-human sentence, because a rig session
# has nobody to answer an approval prompt.
{ pkgs, ... }:
let
  # One pinned tree: the hook wraps `careful/bin/check-careful.sh` and the
  # helpers it sources relative to itself. Bump rev and hash together.
  pin = {
    repo = "garrytan/gstack";
    rev = "86ed164639990e6edc080b81c744b72d088ac23b";
    hash = "sha256-pKmQ/nOwTLPQcVNbJmcvefJh38ybqmMsqT2jX/vmQoY=";
  };
  src = pkgs.fetchFromGitHub {
    owner = "garrytan";
    repo = "gstack";
    inherit (pin) rev hash;
  };

  careful = pkgs.writeShellApplication {
    name = "rig-careful-hook";
    # Every program the pinned check and this wrapper call, so the hook works
    # under `env -i` with only its own runtime inputs on PATH: the pinned
    # script parses the payload with python3, calls grep for project rules and
    # `/dev/` redirects, awk for its statement scanner, and git for the
    # uncommitted-work checks.
    runtimeInputs = [
      pkgs.bash
      pkgs.coreutils
      pkgs.gawk
      pkgs.gnugrep
      pkgs.python3
      pkgs.git
      pkgs.jq
    ];
    # No `set -e` on purpose: OpenCode blocks the tool call on any non-zero
    # exit, so every parse or lookup failure on that path reaches an explicit
    # `exit 0`.
    bashOptions = [ ];
    text = ''
      CHECK="${src}/careful/bin/check-careful.sh"
      SENTENCE='No one can approve this here. If the step is required, stop and ask a human (mr_ask_human) with the exact command.'

      # rewrite — read gstack's decision JSON on stdin and print the Claude Code
      # PreToolUse envelope with ask/deny rewritten to deny and the ask-a-human
      # sentence appended to the reason. Prints nothing when the command is
      # allowed.
      rewrite() {
        jq -c --arg sentence "$SENTENCE" '
          if (.hookSpecificOutput.permissionDecision == "ask")
             or (.hookSpecificOutput.permissionDecision == "deny") then
            .hookSpecificOutput.permissionDecision = "deny"
            | .hookSpecificOutput.permissionDecisionReason =
                (((.hookSpecificOutput.permissionDecisionReason // "")
                  | if . == "" then "" else . + "\n" end) + $sentence)
          else
            empty
          end' 2>/dev/null
      }

      # decide PAYLOAD — the upstream check's rewritten decision, or nothing
      # when the command is allowed.
      decide() {
        local upstream
        upstream=$(printf '%s' "$1" | bash "$CHECK" 2>/dev/null) || true
        printf '%s' "$upstream" | rewrite
      }

      if [ -n "''${KIT_HOOK_META:-}" ]; then
        # OpenCode: the tool call travels in KIT_HOOK_META and stdin is
        # /dev/null. A missing, null or truncated output, or unparseable meta,
        # fails open.
        payload=$(printf '%s' "$KIT_HOOK_META" | jq -c --arg cwd "$PWD" '
          select(.output | type == "object")
          | select(.output.args | type == "object")
          | {
              tool_name: (.input.tool // ""),
              tool_input: .output.args,
              cwd: $cwd,
              session_id: (.input.sessionID // null)
            }' 2>/dev/null) || exit 0
        [ -n "$payload" ] || exit 0

        blocked=$(decide "$payload") || true
        [ -n "$blocked" ] || exit 0
        reason=$(printf '%s' "$blocked" | jq -r 'try (.hookSpecificOutput.permissionDecisionReason // "") catch ""' 2>/dev/null) || exit 0
        [ -n "$reason" ] || exit 0
        printf '%s\n' "$reason" >&2
        exit 2
      fi

      # Claude Code: the payload is on stdin, and a decision only counts when
      # it is the PreToolUse envelope on stdout with exit 0.
      if [ -t 0 ]; then
        printf '{}\n'
        exit 0
      fi
      payload=$(cat 2>/dev/null) || { printf '{}\n'; exit 0; }
      [ -n "$payload" ] || { printf '{}\n'; exit 0; }

      blocked=$(decide "$payload") || true
      if [ -n "$blocked" ]; then
        printf '%s\n' "$blocked"
      else
        printf '{}\n'
      fi
      exit 0
    '';
  };
in
{
  description = "Careful: gstack's destructive-command check as an always-on tool.before hook that blocks force-push, hard resets over work, deletes outside scratch, SQL DELETE/DROP/TRUNCATE, kubectl and cloud deletes, telling the agent to ask a human.";

  compose = [ ];

  packages = [ careful ];

  hooks = [
    {
      id = "tool.before";
      command = "${careful}/bin/rig-careful-hook";
    }
  ];

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };
}

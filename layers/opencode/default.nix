{ lib, pkgs, ... }:
let
  generate = import ./files.nix;
in
{
  description = "OpenCode harness: CLI, ACP session service, and generated vendor configuration.";
  packages = [ pkgs.opencode ];
  # Runtime session/history state (auth, sessions, message store) under
  # `$HOME`, preserved across archive→recycle. Config and plugins under
  # `~/.config` are re-materialized, not kept.
  lifecycle.keepPaths = [ "~/.local/share/opencode" ];
  materializeGenerator = generate;
  # Warm ACP service: JSON-RPC on stdio, so no `ready` probe. `opencode acp`
  # starts a private OpenCode server (`opencode serve --stdio`, random port and
  # password) and drives it; the runtime sends `initialize` and `session/new`,
  # and `session/load` with the id from acp-session.json after a restart.
  services.opencode = {
    command = [ "bash" "./harness/opencode/acp.sh" ];
    work = { kind = "acp"; };
  };
  tty = {
    command = [ "bash" "./harness/opencode/tty.sh" ];
    service = "opencode";
  };
  files."harness/opencode/acp.sh".source = ./acp.sh;
  files."harness/opencode/tty.sh".source = ./tty.sh;
}

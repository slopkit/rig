# A harness's interactive terminal: what `rig attach` runs in a PTY inside the
# session root. Later compose entries win; the agent overlay wins last.
{ lib }:
{ ... }:
{
  options = {
    command = lib.mkOption {
      type = lib.types.nonEmptyListOf lib.types.str;
      description = ''
        argv of the terminal client, run in the session root under a PTY with
        the workdir as cwd. A `./` first word resolves against the agent home.
      '';
    };
    service = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = ''
        A session service this terminal talks to. The client gets that
        service's env as the runtime rebound it (its listen address), so
        `opencode attach` reaches the server the session started.
      '';
    };
    env = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = { };
      description = "Extra env for the terminal client.";
    };
  };
}

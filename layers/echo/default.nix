{ lib, pkgs, ... }:
{
  description = "Echo ACP harness: scripted session updates, no LLM/secrets.";
  packages = [ pkgs.python3 ];
  services.echo = { command = [ "python3" "./harness/echo/acp.py" ]; work = { kind = "acp"; }; };
  files."harness/echo/acp.py".source = ./acp.py;
}

# Devenv-only options for the shell layer (not imported by kit evalKit / agent flakes).
{ config, lib, ... }:
{
  config = lib.mkIf config.agent.layers.shell.enable {
    languages.python.enable = true;
    languages.python.version = "3.11";
  };
}

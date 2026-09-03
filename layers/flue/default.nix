# Flue layer — Node 26 so `flue` (from @slopkit/agency) can run in-session.
{ lib, pkgs, ... }:
{
  agent.layers.flue = {
    enable = lib.mkDefault false;
    description = "Node 26 + Flue CLI target for in-session `flue run`.";
    depends = [ ];

    skills = [
      {
        name = "flue";
        path = ./SKILL.md;
      }
    ];

    packages = [ pkgs.nodejs_26 ];

    sandbox = {
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };

    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
  };
}

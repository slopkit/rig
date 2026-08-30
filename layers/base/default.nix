# Base layer — shared agent runtime conventions.
{ lib, pkgs, ... }:
{
  agent.layers.base = {
    enable = lib.mkDefault false;
    description = "Shared agent runtime: jq, curl, and agentfile conventions.";

    skills = [
      {
        name = "agentfile-base";
        path = ./SKILL.md;
      }
    ];

    module = {
      packages = [ pkgs.curl pkgs.jq ];
    };
  };
}

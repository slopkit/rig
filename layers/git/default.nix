# Git layer — shared VCS tooling for forge layers.
{ lib, pkgs, ... }:
{
  agent.layers.git = {
    enable = lib.mkDefault false;
    description = "Git CLI and base VCS conventions.";
    depends = [ "base" ];

    skills = [
      {
        name = "git";
        path = ./SKILL.md;
      }
    ];

    sandbox = {
      # no egress by default from git alone
      fs.writeAllow = [ "/workspace" ];
    };

    module = {
      packages = [ pkgs.git ];
    };
  };
}

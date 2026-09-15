# Git layer — shared VCS tooling for forge layers.
{ lib, layers, pkgs, ... }:
{
    description = "Git CLI and base VCS conventions.";
  compose = [ layers.base ];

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

    packages = [ pkgs.gitMinimal ];
}

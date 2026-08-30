# GitLab-only agent composition.
{ lib, ... }:
{
  agent = {
    name = "gitlab-only";
    description = "GitLab-focused agent without GitHub layer.";
    stack = [ "base" "gitlab" ];
    layers = {
      base.enable = true;
      gitlab.enable = true;
      github.enable = false;
    };
  };
}

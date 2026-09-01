# GitLab-only agent composition.
{ lib, ... }:
{
  agent = {
    name = "gitlab-only";
    description = "GitLab-focused agent without GitHub layer.";
    stack = [ "gitlab" ];
    layers = {
      git.enable = true;
      gitlab.enable = true;
      github.enable = false;
    };
  };
}

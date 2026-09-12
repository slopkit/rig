# GitLab-only agent composition.
{ lib, ... }:
{
  agent = {
    name = "gitlab-only";
    description = "GitLab-focused agent without GitHub layer.";
    stack = [ "secretGuard" "gitlab" ];
    layers = {
      secretGuard.enable = true;
      git.enable = true;
      gitlab.enable = true;
      github.enable = false;
    };
  };
}

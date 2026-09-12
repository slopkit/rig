# GitLab-only agent composition.
{ lib, ... }:
{
  agent = {
    name = "gitlab-only";
    description = "GitLab-focused agent without GitHub layer.";
    stack = [ "secret-guard" "gitlab" ];
    layers = {
      "secret-guard".enable = true;
      git.enable = true;
      gitlab.enable = true;
      github.enable = false;
    };
  };
}

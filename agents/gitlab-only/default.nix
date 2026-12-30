# GitLab-only agent composition.
{ layers, ... }:
{
  agent = {
    name = "gitlab-only";
    description = "GitLab-focused agent without GitHub layer.";
    compose = [ layers."secret-guard" layers.gitlab ];
  };
}

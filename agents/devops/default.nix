# DevOps agent — GitLab + GitHub forge layers on the base runtime.
{ lib, ... }:
{
  agent = {
    name = "devops";
    description = "Cross-forge devops agent: GitLab and GitHub skills, MCP, and secrets.";
    # git is pulled via depends from gitlab/github
    stack = [ "base" "gitlab" "github" ];
    layers = {
      base.enable = true;
      git.enable = true;
      gitlab.enable = true;
      github.enable = true;
    };
  };
}

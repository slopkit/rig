# DevOps agent — GitLab + GitHub forge layers on the base runtime.
{ layers, ... }:
{
  agent = {
    name = "devops";
    description = "Cross-forge devops agent: GitLab and GitHub skills, MCP, and secrets.";
    # git is pulled via depends from gitlab/github
    compose = [
      layers."secret-guard"
      layers.gitlab
      layers.github
    ];
  };
}

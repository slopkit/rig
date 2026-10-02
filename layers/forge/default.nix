{ lib, pkgs, ... }:
{
    description = "Forge and VCS CLIs: GitHub CLI, GitLab CLI, and Jujutsu.";

    packages = [
      pkgs.gh
      pkgs.glab
      pkgs.jujutsu
    ];

    secrets = {
      GH_TOKEN = {
        description = "GitHub token for gh (repo, workflow scopes)";
        required = false;
      };
      GITHUB_TOKEN = {
        description = "GitHub token fallback read by gh";
        required = false;
      };
      GITLAB_TOKEN = {
        description = "GitLab personal access token for glab (api scope)";
        required = false;
      };
      GITLAB_HOST = {
        description = "GitLab host for glab (default gitlab.com)";
        required = false;
        default = "gitlab.com";
      };
    };

    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };

    sandbox = {
      network.allow = [
        { domain = "github.com"; }
        { domain = "api.github.com"; }
        { domain = "codeload.github.com"; }
        { domain = "*.githubusercontent.com"; }
        { domain = "gitlab.com"; }
        { domain = "*.gitlab.com"; }
      ];
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}

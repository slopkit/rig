# GitLab layer — skill, MCP, and secrets for GitLab-backed agents.
{ lib, pkgs, ... }:
{
  agent.layers.gitlab = {
    enable = lib.mkDefault false;
    description = "GitLab forge integration: workflow skill, MCP server, and GITLAB_* secrets.";

    skills = [
      {
        name = "gitlab";
        path = ./SKILL.md;
      }
    ];

    mcp.gitlab = {
      description = "GitLab Model Context Protocol server (stdio).";
      # Placeholder package — swap for your preferred GitLab MCP implementation.
      command = "npx";
      args = [ "-y" "@modelcontextprotocol/server-gitlab" ];
      secretsScope = "gitlab";
      env = {
        # Non-secret defaults; tokens come from secretspec scope `gitlab`.
        GITLAB_API_URL = "https://gitlab.com/api/v4";
      };
    };

    secretspec = ./secretspec.toml;

    module = {
      packages = [ pkgs.glab ];
      scripts.gitlab-status.exec = ''
        echo "GitLab layer active"
        echo "  MCP scope: gitlab"
        echo "  skill: layers/gitlab/SKILL.md"
        if command -v glab >/dev/null 2>&1; then
          glab version 2>/dev/null || true
        fi
      '';
    };
  };
}

# GitLab layer — skill, MCP, secrets, sandbox, depends on git.
{ lib, pkgs, ... }:
{
  agent.layers.gitlab = {
    enable = lib.mkDefault false;
    description = "GitLab forge integration: workflow skill, MCP server, and GITLAB_* secrets.";
    depends = [ "git" ];

    skills = [
      {
        name = "gitlab";
        path = ./SKILL.md;
      }
    ];

    mcp.gitlab = {
      description = "GitLab Model Context Protocol server (stdio).";
      command = "npx";
      args = [ "-y" "@modelcontextprotocol/server-gitlab" ];
      secretsScope = "gitlab";
      env = {
        GITLAB_API_URL = "https://gitlab.com/api/v4";
      };
      # Node on a shared libssl: the secretGuard exec/stdio and SSL_write wrap
      # already carries the fake env to the network, so this server needs no
      # `agent.layers.secretGuard.privileged` entry.
    };

    secrets = {
      GITLAB_TOKEN = {
        description = "GitLab personal access or project token";
        required = true;
        secret = true;
      };
      GITLAB_HOST = {
        description = "GitLab host (e.g. gitlab.com)";
        required = false;
        default = "gitlab.com";
      };
    };

    sandbox = {
      network.allow = [
        { domain = "gitlab.com"; }
        { domain = "*.gitlab.com"; }
      ];
      fs.writeAllow = [ "/workspace" ];
    };

    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };

    hooks = [
      {
        id = "tool.before";
        command = "echo kit-hook:gitlab-tool-before";
      }
    ];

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
}

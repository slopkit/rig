# GitHub layer — skill, MCP, secrets, sandbox, depends on git.
{ lib, pkgs, ... }:
{
  agent.layers.github = {
    enable = lib.mkDefault false;
    description = "GitHub forge integration: workflow skill, MCP server, and GITHUB_* secrets.";
    depends = [ "git" ];

    skills = [
      {
        name = "github";
        path = ./SKILL.md;
      }
    ];

    mcp.github = {
      description = "GitHub Model Context Protocol server (stdio).";
      command = "npx";
      args = [ "-y" "@modelcontextprotocol/server-github" ];
      secretsScope = "github";
      env = { };
      # Node on a shared libssl: the secretGuard exec/stdio and SSL_write wrap
      # already carries the fake env to the network, so this server needs no
      # `agent.layers.secretGuard.privileged` entry.
    };

    secrets = {
      GITHUB_TOKEN = {
        description = "GitHub personal access token or fine-grained token";
        required = true;
        secret = true;
      };
    };

    sandbox = {
      network.allow = [
        { domain = "github.com"; }
        { domain = "api.github.com"; }
      ];
      fs.writeAllow = [ "/workspace" ];
    };

    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };

    packages = [ pkgs.gh ];

    scripts.github-status.exec = ''
      echo "GitHub layer active"
      echo "  MCP scope: github"
      echo "  skill: layers/github/SKILL.md"
      if command -v gh >/dev/null 2>&1; then
        gh --version 2>/dev/null | head -1 || true
      fi
    '';
  };
}

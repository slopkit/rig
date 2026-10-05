# Worktrunk layer — `wt`, the upstream worktrunk skill, and a raw `git worktree` guard.
{ lib, layers, pkgs, ... }:
{
  description = "Worktrunk (`wt`) worktree workflows: the pinned upstream skill plus a portable tool.before guard that blocks raw `git worktree`.";

  compose = [ layers.git ];

  packages = [ pkgs.worktrunk ];

  # Canonical upstream guidance; reference/*.md loads on demand. Keep rev and
  # hash on the same release as pkgs.worktrunk — a nixpkgs bump means bumping
  # both in one change.
  skills = [
    {
      name = "worktrunk";
      repo = "max-sixty/worktrunk";
      skill = "worktrunk";
      rev = "v0.74.0";
      hash = "sha256-uSGGnQ8VmkbSuy8RrdRXEc4thNTlXfdsIolp2wWrGAk=";
    }
  ];

  sandbox = {
    # Worktrees land as siblings of the session workdir (/home/agent/workdir →
    # /home/agent/<name>); wt also writes ~/.config/worktrunk and ~/.cache/worktrunk.
    fs.writeAllow = [ "/home/agent" ];
  };

  files."AGENTS.md" = {
    source = ./AGENTS.md;
    mergeable = true;
  };

  files.".rig/worktrunk-git-guard.sh".source = ./files/worktrunk-git-guard.sh;

  hooks = [
    {
      id = "tool.before";
      command = "bash \"$HOME/.rig/worktrunk-git-guard.sh\"";
    }
  ];
}

# Agent: DeepSeek OpenCode writer with pstack unslop + git over SSH.
{ lib, ... }:
{
  agent = {
    name = "deepwriter";
    description = "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.";
    stack = [ "secretGuard" "shell" "git" "git-ssh" "unslop" "opencode" "deepseek" ];
    layers = {
      secretGuard.enable = true;
      shell.enable = true;
      git.enable = true;
      "git-ssh".enable = true;
      unslop.enable = true;
      opencode.enable = true;
      deepseek.enable = true;
    };
  };
}

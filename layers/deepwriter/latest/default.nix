# Agent: DeepSeek OpenCode writer with pstack unslop + git over SSH.
{ lib, ... }:
{
  agent = {
    name = "deepwriter";
    description = "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.";
    stack = [ "shell" "git" "git-ssh" "unslop" "deepseek" ];
    layers = {
      shell.enable = true;
      git.enable = true;
      "git-ssh".enable = true;
      unslop.enable = true;
      deepseek.enable = true;
    };
  };
}

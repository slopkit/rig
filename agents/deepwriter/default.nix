# Agent: DeepSeek OpenCode writer with pstack unslop + git over SSH.
{ lib, ... }:
{
  agent = {
    name = "deepwriter";
    description = "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.";
    stack = [ "secret-guard" "shell" "git" "git-ssh" "unslop" "deepseek" ];
    layers = {
      "secret-guard".enable = true;
      shell.enable = true;
      git.enable = true;
      "git-ssh".enable = true;
      unslop.enable = true;
      deepseek.enable = true;
    };
  };
}

# Sample agent: unslop + DeepSeek OpenCode + git over SSH + attach packages (bash).
{ lib, ... }:
{
  agent = {
    name = "unslop-sample";
    description = "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.";
    stack = [ "base" "shell" "git" "git-ssh" "unslop" "deepseek" ];
    layers = {
      base.enable = true;
      shell.enable = true;
      git.enable = true;
      "git-ssh".enable = true;
      unslop.enable = true;
      deepseek.enable = true;
    };
  };
}

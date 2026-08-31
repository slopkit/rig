# Sample agent: unslop + DeepSeek OpenCode + git over SSH.
{ lib, ... }:
{
  agent = {
    name = "unslop-sample";
    description = "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.";
    stack = [ "base" "git" "git-ssh" "unslop" "deepseek" ];
    layers = {
      base.enable = true;
      git.enable = true;
      "git-ssh".enable = true;
      unslop.enable = true;
      deepseek.enable = true;
    };
  };
}

# Agent: DeepSeek OpenCode writer with pstack unslop + git over SSH.
{ lib, layers, ... }:
{
  agent = {
    name = "deepwriter";
    description = "OpenCode + DeepSeek + pstack unslop + git/SSH secrets.";
    compose = [ layers."secret-guard" layers.shell layers.git layers."git-ssh" layers.unslop layers.opencode layers.deepseek ];
  };
}

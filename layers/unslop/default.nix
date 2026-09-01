# Layer: unslop skill from backnotprop/pstack (pinned rev + sha256).
{ lib, ... }:
{
  agent.layers.unslop = {
    enable = lib.mkDefault false;
    description = "pstack unslop — cut AI tells from writing (fetchFromGitHub pin).";
    skills = [
      {
        name = "unslop";
        repo = "backnotprop/pstack";
        skill = "unslop";
        rev = "18e0e908a13553b0e58d065ab26dbc9a972ec8ba";
        hash = "sha256-NRg2kDFSV1O6v9YgHkYx2Yv8dZDs7pdQXPuyqXaGSNo=";
      }
    ];
    files."AGENTS.md" = {
      source = ./AGENTS.md;
      mergeable = true;
    };
  };
}

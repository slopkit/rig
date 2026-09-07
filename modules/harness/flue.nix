# Flue harness — warm service contract from native entities.
{ lib }:
{ agent, skills, hooks, models }:
let
  roleNames = [ "scaffolder" "planner" "developer" "reviewer" "tester" ];
  raw = agent.name;
  role =
    if lib.hasPrefix "agency-" raw then lib.removePrefix "agency-" raw else raw;
  # Flue 2.x resolveAgentModule / db only accept filesystem paths (not package
  # exports). Agency is installed into the session root at this fixed location.
  agencyRoot = "/lib/node_modules/@slopkit/agency";
  entry =
    if lib.elem role roleNames then
      "${agencyRoot}/src/agents/${role}.ts"
    else
      role;

  harnessJson = builtins.toJSON { mode = "service"; } + "\n";

  serviceEnv = {
    FLUE_LISTEN = "127.0.0.1:3583";
    FLUE_AGENT_MODULE = entry;
    CI_PROJECT_DIR = "/home/agent/workdir";
  } // lib.optionalAttrs (lib.elem role roleNames) {
    FLUE_DB_MODULE = "${agencyRoot}/db.ts";
  };

  servicesJson = builtins.toJSON {
    services.flue = {
      command = [ "flue-agent-server" ];
      env = serviceEnv;
      ready = {
        tcp = "127.0.0.1:3583";
        timeoutMs = 60000;
      };
      work = {
        kind = "http";
        url = "http://127.0.0.1:3583/v1/prompt";
      };
    };
  } + "\n";
in
{
  name = "flue";
  files = {
    "harness.json" = harnessJson;
    "services.json" = servicesJson;
  };
  skillLinks = [
    ".flue/skills"
  ];
}

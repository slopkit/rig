# Flue harness — warm service contract from native entities.
{ lib }:
{ agent, skills, hooks, models }:
let
  # Materialize applies every harness module to every agent, so this one must
  # stay inert unless the agent actually stacks the flue layer. Otherwise every
  # agent would ship a services.json the runtime then tries to start.
  enabled =
    (agent.layers.flue.enable or false)
    || lib.elem "flue" (agent.stack or [ ]);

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

  harnessJson = builtins.toJSON {
    mode = "service";
    privileged = lib.elem "harness:flue" (agent.secretGuard.privileged or [ ]);
  } + "\n";

  serviceEnv = {
    FLUE_LISTEN = listen;
    FLUE_AGENT_MODULE = entry;
    CI_PROJECT_DIR = "/home/agent/workdir";
  } // lib.optionalAttrs (lib.elem role roleNames) {
    FLUE_DB_MODULE = "${agencyRoot}/db.ts";
  };

  # Template listen address. The runtime allocates a free loopback port per
  # session and rewrites services.json before it starts the service.
  listen = "127.0.0.1:3583";

  servicesJson = builtins.toJSON {
    services.flue = {
      command = [ "flue-agent-server" ];
      env = serviceEnv;
      privileged = lib.elem "service:flue" (agent.secretGuard.privileged or [ ]);
      ready = {
        tcp = listen;
        timeoutMs = 60000;
      };
      work = {
        kind = "http";
        url = "http://${listen}/v1/prompt";
      };
    };
  } + "\n";
in
{
  name = "flue";
  files = lib.optionalAttrs enabled {
    "harness.json" = harnessJson;
    "services.json" = servicesJson;
  };
  skillLinks = lib.optionals enabled [
    ".flue/skills"
  ];
}

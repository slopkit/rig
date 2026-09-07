# Flue harness — config + run contract from native entities.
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

  harnessJson = builtins.toJSON {
    run = [ "flue" "run" entry ];
  } + "\n";

  defaultModel = models.default;

  flueConfig = ''
    import { defineConfig } from "@flue/runtime/config";

    export default defineConfig({
      target: "node",
      db: "${agencyRoot}/db.ts",
    });
  '';
  modelHint =
    if defaultModel == null then "" else
    "# default model from layers: ${defaultModel}\n";
in
{
  name = "flue";
  files = {
    "harness.json" = harnessJson;
    "flue.config.ts" = modelHint + flueConfig;
  };
  skillLinks = [
    ".flue/skills"
  ];
}

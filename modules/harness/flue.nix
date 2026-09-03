# Flue harness — config + run contract from native entities.
{ lib }:
{ agent, skills, hooks, models }:
let
  roleNames = [ "scaffolder" "planner" "developer" "reviewer" "tester" ];
  raw = agent.name;
  role =
    if lib.hasPrefix "agency-" raw then lib.removePrefix "agency-" raw else raw;
  entry =
    if lib.elem role roleNames then "@slopkit/agency/agents/${role}" else role;

  harnessJson = builtins.toJSON {
    run = [ "flue" "run" entry ];
  } + "\n";

  defaultModel = models.default;

  flueConfig = ''
    import { defineConfig } from "@flue/runtime/config";

    export default defineConfig({
      target: "node",
      db: "@slopkit/agency/db",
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

#!/usr/bin/env bun
/**
 * kit — layered agent compositions (Nix modules + devenv + secretspec + supervisor)
 */
import { resolveRoot } from "./lib/root.ts";
import { listAgents, listLayers } from "./lib/catalog.ts";
import { inspectTarget, stackOf } from "./lib/inspect.ts";
import { runDevenv, runSecretsCheck } from "./lib/devenv.ts";

const USAGE = `kit — layered agent compositions (Nix modules + devenv + secretspec)

Usage:
  kit list-layers              List available layers
  kit list-agents              List agent compositions
  kit inspect <name>           Show layer or agent metadata
  kit stack <agent>            Print layer stack for an agent
  kit build [<profile>]        Materialize .agent/ via devenv (default: devops)
  kit shell [<profile>]        Enter devenv shell with profile (default: devops)
  kit up [<profile>]           Start MCP processes for profile (default: devops)
  kit secrets <agent>          secretspec check for an agent manifest
  kit help                     Show this help

See AGENTS.md for architecture. More commands (compose, pull, serve) land in v1 foundation.
`;

function pad(name: string, width = 16): string {
  return name.length >= width ? name : name + " ".repeat(width - name.length);
}

async function main(): Promise<void> {
  const root = resolveRoot();
  process.chdir(root);

  const [cmd = "help", ...args] = Bun.argv.slice(2);

  switch (cmd) {
    case "list-layers":
    case "layers": {
      const layers = await listLayers(root);
      console.log("Layers:");
      for (const layer of layers) {
        console.log(`  ${pad(layer.name)} ${layer.description}`);
      }
      break;
    }
    case "list-agents":
    case "agents": {
      const agents = await listAgents(root);
      console.log("Agents:");
      for (const agent of agents) {
        console.log(`  ${pad(agent.name)} stack: ${agent.stack.join(" ")}`);
      }
      break;
    }
    case "inspect": {
      const name = args[0];
      if (!name) {
        console.error("error: inspect requires a layer or agent name");
        process.exit(1);
      }
      await inspectTarget(root, name);
      break;
    }
    case "stack": {
      const name = args[0];
      if (!name) {
        console.error("error: stack requires an agent name");
        process.exit(1);
      }
      const stack = await stackOf(root, name);
      console.log(stack.join(" "));
      break;
    }
    case "build": {
      const profile = args[0] ?? "devops";
      await runDevenv(root, [
        "--profile",
        profile,
        "--secretspec-provider",
        "dotenv",
        "shell",
        "--",
        "agentfile-build",
      ]);
      break;
    }
    case "shell": {
      const profile = args[0] ?? "devops";
      await runDevenv(
        root,
        ["--profile", profile, "--secretspec-provider", "dotenv", "shell"],
        { replace: true },
      );
      break;
    }
    case "up": {
      const profile = args[0] ?? "devops";
      await runDevenv(
        root,
        ["--profile", profile, "--secretspec-provider", "dotenv", "up"],
        { replace: true },
      );
      break;
    }
    case "secrets": {
      const agent = args[0];
      if (!agent) {
        console.error("error: secrets requires an agent name");
        process.exit(1);
      }
      await runSecretsCheck(root, agent);
      break;
    }
    case "help":
    case "-h":
    case "--help":
      console.log(USAGE);
      break;
    default:
      console.error(`unknown command: ${cmd}`);
      console.log(USAGE);
      process.exit(1);
  }
}

await main();

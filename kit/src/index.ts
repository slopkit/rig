#!/usr/bin/env bun
/**
 * kit — layered agent compositions (Nix modules + devenv + secretspec + supervisor)
 */
import { join } from "node:path";
import { resolveRoot } from "./lib/root.ts";
import { listAgents, listLayers } from "./lib/catalog.ts";
import { inspectTarget, stackOf } from "./lib/inspect.ts";
import { runDevenv, runSecretsCheck } from "./lib/devenv.ts";
import {
  defaultCacheDir,
  findKitConfig,
  loadKitConfig,
  pullLayer,
} from "./lib/registry.ts";
import { materializeOpenCodeHooks } from "./lib/hooks/opencode.ts";

const USAGE = `kit — layered agent compositions (Nix modules + devenv + secretspec)

Usage:
  kit list-layers              List available layers
  kit list-agents              List agent compositions
  kit inspect <name>           Show layer or agent metadata
  kit stack <agent>            Print layer stack for an agent
  kit pull <ref>               Pull layer into cache (registry/name@tag)
  kit compose <agent> [--harness opencode]
                               Resolve stack, pull layers; optional OpenCode hooks plugin
  kit build [<profile>]        Materialize .agent/ via devenv (default: devops)
  kit shell [<profile>]        Enter devenv shell with profile (default: devops)
  kit up [<profile>]           Start MCP processes for profile (default: devops)
  kit secrets <agent>          secretspec check for an agent manifest
  kit help                     Show this help

Refs prefer name@latest. Config: kit.toml (see kit.toml.example). See AGENTS.md.
`;

function pad(name: string, width = 16): string {
  return name.length >= width ? name : name + " ".repeat(width - name.length);
}

function takeFlag(args: string[], name: string): { value: string | undefined; rest: string[] } {
  const out: string[] = [];
  let value: string | undefined;
  for (let i = 0; i < args.length; i++) {
    if (args[i] === name && args[i + 1]) {
      value = args[++i];
      continue;
    }
    out.push(args[i]);
  }
  return { value, rest: out };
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
    case "pull": {
      const ref = args[0];
      if (!ref) {
        console.error("error: pull requires a layer ref (registry/name@tag)");
        process.exit(1);
      }
      const configPath = findKitConfig(root) ?? join(root, "kit.toml");
      const cfg = loadKitConfig(configPath);
      const cache = process.env.KIT_CACHE_DIR ?? defaultCacheDir();
      const dest = await pullLayer(ref, cfg, cache);
      console.log(dest);
      break;
    }
    case "compose": {
      const { value: harness, rest } = takeFlag(args, "--harness");
      const agent = rest[0];
      if (!agent) {
        console.error("error: compose requires an agent name");
        process.exit(1);
      }
      const stack = await stackOf(root, agent);
      const configPath = findKitConfig(root) ?? join(root, "kit.toml");
      const cfg = loadKitConfig(configPath);
      const cache = process.env.KIT_CACHE_DIR ?? defaultCacheDir();
      console.log(`compose ${agent}: ${stack.join(" → ")}`);
      for (const layer of stack) {
        const dest = await pullLayer(`local/${layer}@latest`, cfg, cache);
        console.log(`  ${layer} → ${dest}`);
      }
      if (harness === "opencode") {
        // Placeholder hooks until layers declare portable hooks in Nix; demonstrates materializer path.
        const outDir = join(root, ".agent", "harness", "opencode");
        const plugin = materializeOpenCodeHooks(
          [
            {
              id: "tool.before",
              command: "true",
              layer: stack[stack.length - 1] ?? agent,
            },
          ],
          outDir,
        );
        console.log(`  OpenCode hooks → ${plugin}`);
      } else if (harness) {
        console.error(`error: unknown harness '${harness}' (v1 supports: opencode)`);
        process.exit(1);
      }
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

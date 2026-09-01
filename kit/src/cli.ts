#!/usr/bin/env bun
/**
 * kit CLI command tree (citty).
 */
import { defineCommand, runMain } from "citty";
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
  pushLayer,
} from "./lib/registry.ts";
import { runtimeFromEnv, type WorkdirSpec } from "./lib/runtime-client.ts";

function pad(name: string, width = 16): string {
  return name.length >= width ? name : name + " ".repeat(width - name.length);
}

function chdirRoot(): string {
  const root = resolveRoot();
  process.chdir(root);
  return root;
}

async function withRuntime<T>(root: string, fn: () => Promise<T>): Promise<T> {
  const { ensureRuntimeBackground } = await import("./lib/serve.ts");
  try {
    await ensureRuntimeBackground({ root });
  } catch (e) {
    console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
    process.exit(1);
  }
  try {
    return await fn();
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    const hint =
      /SELF_SIGNED|self.?signed|CERT|certificate/i.test(msg)
        ? "\nhint: pull latest kit — localhost self-signed certs are accepted automatically"
        : /fetch|ECONNREFUSED|connection|Failed to connect|Unable to connect|Network/i.test(msg)
          ? "\nhint: run `bun run kit -- runtime start` or retry sessions create (auto-starts runtime)"
          : "";
    console.error(`error: ${msg}${hint}`);
    process.exit(1);
  }
}

const listLayersCommand = defineCommand({
  meta: { name: "list-layers", description: "List available layers" },
  aliases: ["layers"],
  async run() {
    const root = chdirRoot();
    const layers = await listLayers(root);
    console.log("Layers:");
    for (const layer of layers) {
      console.log(`  ${pad(layer.name)} ${layer.description}`);
    }
  },
});

const listAgentsCommand = defineCommand({
  meta: { name: "list-agents", description: "List agent compositions" },
  aliases: ["agents"],
  async run() {
    const root = chdirRoot();
    const agents = await listAgents(root);
    console.log("Agents:");
    for (const agent of agents) {
      console.log(`  ${pad(agent.name)} stack: ${agent.stack.join(" ")}`);
    }
  },
});

const inspectCommand = defineCommand({
  meta: { name: "inspect", description: "Show layer or agent metadata" },
  args: {
    name: { type: "positional", description: "Layer or agent name", required: true },
  },
  async run({ args }) {
    const root = chdirRoot();
    await inspectTarget(root, args.name);
  },
});

const stackCommand = defineCommand({
  meta: { name: "stack", description: "Print layer stack for an agent" },
  args: {
    agent: { type: "positional", description: "Agent name", required: true },
  },
  async run({ args }) {
    const root = chdirRoot();
    const stack = await stackOf(root, args.agent);
    console.log(stack.join(" "));
  },
});

const buildCommand = defineCommand({
  meta: { name: "build", description: "Materialize .agent/ via devenv" },
  args: {
    profile: { type: "positional", description: "Devenv profile", default: "devops" },
  },
  async run({ args }) {
    const root = chdirRoot();
    await runDevenv(root, [
      "--profile",
      args.profile,
      "--secretspec-provider",
      "dotenv",
      "shell",
      "--",
      "agentfile-build",
    ]);
  },
});

const shellCommand = defineCommand({
  meta: { name: "shell", description: "Enter a session shell in its root and workdir" },
  args: {
    session: { type: "positional", description: "Session name or id", required: true },
  },
  async run({ args }) {
    const root = chdirRoot();
    const { ensureRuntimeBackground } = await import("./lib/serve.ts");
    await ensureRuntimeBackground({ root });
    const session = await runtimeFromEnv().get(args.session);
    const { enterSessionShell } = await import("./lib/session-shell.ts");
    try {
      await enterSessionShell(session);
    } catch (e) {
      console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
      process.exit(1);
    }
  },
});

const devenvCommand = defineCommand({
  meta: { name: "devenv", description: "Enter host devenv shell with profile" },
  args: {
    profile: { type: "positional", description: "Profile name", default: "devops" },
  },
  async run({ args }) {
    const root = chdirRoot();
    await runDevenv(
      root,
      ["--profile", args.profile, "--secretspec-provider", "dotenv", "shell"],
      { replace: true },
    );
  },
});

const upCommand = defineCommand({
  meta: { name: "up", description: "Start MCP processes for profile" },
  args: {
    profile: { type: "positional", description: "Profile name", default: "devops" },
  },
  async run({ args }) {
    const root = chdirRoot();
    await runDevenv(
      root,
      ["--profile", args.profile, "--secretspec-provider", "dotenv", "up"],
      { replace: true },
    );
  },
});

const secretsCommand = defineCommand({
  meta: { name: "secrets", description: "secretspec check for an agent manifest" },
  args: {
    agent: { type: "positional", description: "Agent name", required: true },
  },
  async run({ args }) {
    const root = chdirRoot();
    await runSecretsCheck(root, args.agent);
  },
});

const pullCommand = defineCommand({
  meta: { name: "pull", description: "Resolve layer flake → cache flake-ref.json" },
  args: {
    ref: { type: "positional", description: "registry/name@tag", required: true },
  },
  async run({ args }) {
    const root = chdirRoot();
    const configPath = (await findKitConfig(root)) ?? join(root, "kit.toml");
    const cfg = await loadKitConfig(configPath);
    const cache = process.env.KIT_CACHE_DIR ?? defaultCacheDir();
    const dest = await pullLayer(args.ref, cfg, cache);
    console.log(dest);
  },
});

const pushCommand = defineCommand({
  meta: { name: "push", description: "Publish layer flake + lock to filesystem registry" },
  args: {
    src: { type: "positional", description: "Layer directory", required: true },
    ref: { type: "positional", description: "registry/name@tag", required: true },
  },
  async run({ args }) {
    const root = chdirRoot();
    const configPath = (await findKitConfig(root)) ?? join(root, "kit.toml");
    const cfg = await loadKitConfig(configPath);
    const sourceDir = args.src.startsWith("/") ? args.src : join(process.cwd(), args.src);
    const dest = await pushLayer(sourceDir, args.ref, cfg);
    console.log(dest);
  },
});

const composeCommand = defineCommand({
  meta: { name: "compose", description: "nix build agent to .agent/" },
  args: {
    agent: { type: "positional", description: "Agent name", required: true },
    harness: { type: "string", description: "Harness (opencode)" },
  },
  async run({ args }) {
    const root = chdirRoot();
    if (args.harness && args.harness !== "opencode") {
      console.error(`error: unknown harness '${args.harness}' (v1 supports: opencode)`);
      process.exit(1);
    }
    const { evalAgent } = await import("./lib/nix-eval.ts");
    const evaluated = await evalAgent(root, args.agent);
    console.log(`compose ${args.agent}: ${evaluated.stack.join(" → ")} (flake .#agents-${args.agent})`);
    const { materializeAgent } = await import("./lib/materialize.ts");
    const mat = await materializeAgent(root, args.agent, join(root, ".agent"), {
      attr: args.harness === "opencode" ? "opencode" : "default",
    });
    if (mat.errors.length) {
      console.error("materialize errors:");
      for (const e of mat.errors) console.error(`  ${e}`);
      process.exit(1);
    }
    console.log(
      `  materialized → ${mat.outDir} → ${mat.storePath} (files=${mat.files.length} skills=${mat.skills.length} mcp=${mat.mcpServers.length}) via nix build`,
    );
    if (args.harness === "opencode") {
      const hookPath = join(root, ".agent", "harness", "opencode", "opencode-kit-hooks.js");
      if (!(await Bun.file(hookPath).exists())) {
        console.error(`error: expected OpenCode hooks at ${hookPath}`);
        process.exit(1);
      }
      console.log(`  OpenCode hooks → ${hookPath}`);
    }
  },
});

const attachCommand = defineCommand({
  meta: { name: "attach", description: "Attach to session PTY over WSS" },
  args: {
    session: { type: "positional", description: "Session name or id", required: true },
    supervisor: { type: "string", description: "Runtime supervisor URL" },
    script: { type: "string", description: "Script lines (semicolon-separated)" },
  },
  async run({ args }) {
    chdirRoot();
    if (args.supervisor) process.env.KIT_RUNTIME_URL = args.supervisor;
    const { attachSession } = await import("./lib/attach.ts");
    if (args.script) {
      const lines = args.script.split(";").map((s) => s.trim()).filter(Boolean);
      const { output } = await attachSession(args.session, {
        scriptLines: [...lines, "exit"],
        timeoutMs: 15000,
      });
      process.stdout.write(output);
    } else if (!process.stdin.isTTY) {
      const info = await runtimeFromEnv().attachInfo(args.session);
      console.log(JSON.stringify(info, null, 2));
      console.error("hint: run in a TTY for interactive attach, or pass --script 'printf hi'");
    } else {
      await attachSession(args.session);
    }
  },
});

const sessionsCreateCommand = defineCommand({
  meta: { name: "create", description: "Create a runtime session" },
  args: {
    agent: { type: "string", description: "Agent name", required: true },
    name: { type: "string", description: "Session name" },
    backend: { type: "string", description: "Backend (nix|firecracker)", default: "nix" },
    prompt: { type: "string", description: "Initial prompt" },
    "workdir-host": { type: "string", description: "Host workdir path" },
    "workdir-clone": { type: "string", description: "Git clone URL" },
    "workdir-persistent": { type: "string", description: "Persistent workdir name" },
    "workdir-ref": { type: "string", description: "Git ref (clone only)" },
  },
  async run({ args }) {
    const root = chdirRoot();
    const workdirKinds = [args["workdir-host"], args["workdir-clone"], args["workdir-persistent"]].filter(
      (value): value is string => value !== undefined,
    );
    if (workdirKinds.length > 1) {
      console.error(
        "error: sessions create accepts exactly one of --workdir-host, --workdir-clone, or --workdir-persistent",
      );
      process.exit(1);
    }
    if (args["workdir-ref"] && !args["workdir-clone"]) {
      console.error("error: --workdir-ref requires --workdir-clone");
      process.exit(1);
    }
    let workdir: WorkdirSpec | undefined;
    if (args["workdir-host"]) workdir = { kind: "host", path: args["workdir-host"] };
    else if (args["workdir-clone"]) {
      workdir = {
        kind: "clone",
        url: args["workdir-clone"],
        ...(args["workdir-ref"] ? { ref: args["workdir-ref"] } : {}),
      };
    } else if (args["workdir-persistent"]) {
      workdir = { kind: "persistent", name: args["workdir-persistent"] };
    }
    const session = await withRuntime(root, () =>
      runtimeFromEnv().createSession({
        agent: args.agent,
        name: args.name,
        backend: (args.backend as "nix" | "firecracker" | undefined) ?? "nix",
        work: args.prompt ? { prompt: args.prompt } : undefined,
        workdir,
      }),
    );
    console.log(JSON.stringify(session, null, 2));
  },
});

const sessionsListCommand = defineCommand({
  meta: { name: "list", description: "List sessions" },
  async run() {
    const root = chdirRoot();
    const sessions = await withRuntime(root, () => runtimeFromEnv().list());
    if (sessions.length === 0) {
      console.log("(no sessions)");
      return;
    }
    for (const s of sessions) {
      console.log(`${s.id}  ${s.name ?? "-"}  ${s.agent}  ${s.backend}  ${s.status}`);
    }
  },
});

const sessionsGetCommand = defineCommand({
  meta: { name: "get", description: "Show a session" },
  args: {
    id: { type: "positional", description: "Session name or id", required: true },
  },
  async run({ args }) {
    const root = chdirRoot();
    console.log(
      JSON.stringify(await withRuntime(root, () => runtimeFromEnv().get(args.id)), null, 2),
    );
  },
});

const sessionsSuspendCommand = defineCommand({
  meta: { name: "suspend", description: "Suspend a session" },
  args: {
    id: { type: "positional", description: "Session name or id", required: true },
  },
  async run({ args }) {
    const root = chdirRoot();
    console.log(
      JSON.stringify(await withRuntime(root, () => runtimeFromEnv().suspend(args.id)), null, 2),
    );
  },
});

const sessionsResumeCommand = defineCommand({
  meta: { name: "resume", description: "Resume a session" },
  args: {
    id: { type: "positional", description: "Session name or id", required: true },
  },
  async run({ args }) {
    const root = chdirRoot();
    console.log(
      JSON.stringify(await withRuntime(root, () => runtimeFromEnv().resume(args.id)), null, 2),
    );
  },
});

const sessionsCommand = defineCommand({
  meta: { name: "sessions", description: "Runtime session commands" },
  subCommands: {
    create: sessionsCreateCommand,
    list: sessionsListCommand,
    get: sessionsGetCommand,
    suspend: sessionsSuspendCommand,
    resume: sessionsResumeCommand,
  },
});

const runtimeStartCommand = defineCommand({
  meta: { name: "start", description: "Start local runtime" },
  args: {
    port: { type: "string", description: "Listen port" },
    foreground: { type: "boolean", description: "Run in foreground", alias: "f" },
  },
  async run({ args }) {
    const root = chdirRoot();
    const { ensureRuntimeBackground, serveRuntime, runtimeLogPath } = await import("./lib/serve.ts");
    const port = args.port ? Number(args.port) : undefined;
    if (args.foreground) {
      await serveRuntime({ root, port, replace: true });
      return;
    }
    const r = await ensureRuntimeBackground({ root, port });
    if (r.started) console.log(`runtime started (background) → ${r.url}`);
    else console.log(`runtime already up → ${r.url}`);
    console.log(`  config ${r.connectPath}`);
    console.log(`  log ${runtimeLogPath()}`);
  },
});

const runtimeRestartCommand = defineCommand({
  meta: { name: "restart", description: "Restart local runtime" },
  args: {
    port: { type: "string", description: "Listen port" },
  },
  async run({ args }) {
    const root = chdirRoot();
    const { restartRuntimeBackground, runtimeLogPath } = await import("./lib/serve.ts");
    const r = await restartRuntimeBackground({
      root,
      port: args.port ? Number(args.port) : undefined,
    });
    console.log(`runtime restarted → ${r.url}`);
    console.log(`  config ${r.connectPath}`);
    console.log(`  log ${runtimeLogPath()}`);
  },
});

const runtimeStopCommand = defineCommand({
  meta: { name: "stop", description: "Stop local runtime" },
  async run() {
    chdirRoot();
    const { stopBackgroundRuntime, runtimePidPath } = await import("./lib/serve.ts");
    await stopBackgroundRuntime();
    console.log(`runtime stop requested (pid file ${runtimePidPath()})`);
  },
});

const runtimeStatusCommand = defineCommand({
  meta: { name: "status", description: "Show runtime status" },
  async run() {
    chdirRoot();
    const client = runtimeFromEnv();
    try {
      const res = await fetch(`${client.baseUrl.replace(/\/$/, "")}/healthz`, {
        // @ts-expect-error Bun tls
        tls: client.insecureTls ? { rejectUnauthorized: false } : undefined,
      });
      if (!res.ok) {
        console.log(`runtime: down (${client.baseUrl} → HTTP ${res.status})`);
        process.exitCode = 1;
        return;
      }
      const body = (await res.json()) as {
        ok?: boolean;
        service?: string;
        capabilities?: string[];
      };
      console.log(`runtime: up ${client.baseUrl}`);
      console.log(`  service: ${body.service ?? "?"}`);
      console.log(`  capabilities: ${(body.capabilities ?? []).join(", ") || "(none)"}`);
    } catch (e) {
      console.log(
        `runtime: down (${client.baseUrl}) — ${e instanceof Error ? e.message : String(e)}`,
      );
      process.exitCode = 1;
    }
  },
});

const runtimeCommand = defineCommand({
  meta: { name: "runtime", description: "Local runtime supervisor" },
  subCommands: {
    start: runtimeStartCommand,
    restart: runtimeRestartCommand,
    stop: runtimeStopCommand,
    status: runtimeStatusCommand,
  },
});

export const mainCommand = defineCommand({
  meta: {
    name: "kit",
    description: "Layered agent compositions (Nix modules + devenv + secretspec)",
  },
  subCommands: {
    help: defineCommand({
      meta: { name: "help", description: "Show help" },
      run() {
        console.log(`kit — layered agent compositions (Nix modules + devenv + secretspec)

Usage:
  kit list-layers              List available layers
  kit list-agents              List agent compositions
  kit inspect <name>           Show layer or agent metadata
  kit stack <agent>            Print layer stack for an agent
  kit pull <ref>               Resolve layer flake → cache flake-ref.json
  kit push <flake-dir> <ref>   Publish layer flake + lock to filesystem registry
  kit compose <agent> [--harness opencode]
  kit sessions create --agent <name> [...]
  kit sessions list|get|suspend|resume ...
  kit attach <name|id> [--script 'cmd;…'] [--supervisor URL]
  kit build [<profile>]        Materialize .agent/ via devenv
  kit shell <session>          Enter session root shell
  kit devenv [<profile>]       Host devenv shell
  kit up [<profile>]           Start MCP processes
  kit secrets <agent>          secretspec check
  kit runtime start|restart|stop|status
`);
      },
    }),
    "list-layers": listLayersCommand,
    layers: listLayersCommand,
    "list-agents": listAgentsCommand,
    agents: listAgentsCommand,
    inspect: inspectCommand,
    stack: stackCommand,
    build: buildCommand,
    shell: shellCommand,
    devenv: devenvCommand,
    up: upCommand,
    secrets: secretsCommand,
    pull: pullCommand,
    push: pushCommand,
    compose: composeCommand,
    attach: attachCommand,
    sessions: sessionsCommand,
    runtime: runtimeCommand,
  },
});

export function runCli(): void {
  runMain(mainCommand);
}

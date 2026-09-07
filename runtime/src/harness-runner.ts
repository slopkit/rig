import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { bwrapEnterArgs } from "./bwrap.ts";
import type { SessionRecord } from "./backends/types.ts";

export type HarnessJson = {
  run: string[];
};

export type HarnessRunResult = {
  code: number;
  stopReason: "end_turn" | "error";
  output: string;
};

export type SpawnHarness = (
  argv: string[],
  opts: { cwd?: string; env?: NodeJS.ProcessEnv },
) => Promise<{ code: number; output: string }>;

const AGENCY_SECRET_KEYS = [
  "GITLAB_TOKEN",
  "FLUE_DATABASE_URL",
  "DEEPSEEK_API_KEY",
  "GITLAB_HOST",
  "KIT_MEMORY_GROUP",
  "OPENAI_API_KEY",
  "ANTHROPIC_API_KEY",
  "FLUE_MODEL",
] as const;

export function readHarnessJson(homeDir: string): HarnessJson {
  const path = join(homeDir, "harness.json");
  if (!existsSync(path)) {
    throw new Error(`harness.json not found in ${homeDir}`);
  }
  const parsed = JSON.parse(readFileSync(path, "utf8")) as { run?: unknown };
  if (!Array.isArray(parsed.run) || parsed.run.some((x) => typeof x !== "string")) {
    throw new Error("harness.json: run must be a string array");
  }
  return { run: parsed.run };
}

/** Role from a bare agent name or image ref (`repo…/agency-scaffolder:latest`). */
export function roleFromAgentName(agent: string): string {
  const base = agent.split("/").pop() ?? agent;
  const name = (base.split("@")[0] ?? base).split(":")[0] ?? base;
  return name.startsWith("agency-") ? name.slice("agency-".length) : name;
}

/** Map KIT_TOKEN_<ROLE> onto GITLAB_TOKEN for Agency sessions. */
export function agencySessionSecrets(
  agent: string,
  env: NodeJS.ProcessEnv = process.env,
): Record<string, string> {
  const out: Record<string, string> = {};
  for (const key of AGENCY_SECRET_KEYS) {
    const value = env[key];
    if (value) out[key] = value;
  }
  const role = roleFromAgentName(agent).toUpperCase();
  const roleToken = env[`KIT_TOKEN_${role}`];
  if (roleToken) out.GITLAB_TOKEN = roleToken;
  if (!out.GITLAB_HOST) out.GITLAB_HOST = "gitlab.techtailors.net";
  return out;
}

export function buildHarnessArgv(
  run: string[],
  work: { prompt?: string; event?: unknown } | undefined,
  fallbackConversationId?: string,
): string[] {
  const argv = [...run];
  const event = work?.event;
  const conversationId =
    event && typeof event === "object" && event !== null &&
      "conversationId" in event && typeof event.conversationId === "string"
      ? event.conversationId
      : fallbackConversationId;
  if (conversationId) argv.push("--id", conversationId);
  if (work?.prompt !== undefined) argv.push("--message", work.prompt);
  if (event !== undefined) argv.push("--data", JSON.stringify(event));
  return argv;
}

const tails = new Map<string, Promise<unknown>>();

/** FIFO: one harness process per session at a time. */
export function enqueueSessionWork<T>(
  sessionId: string,
  work: () => Promise<T>,
): Promise<T> {
  const prev = tails.get(sessionId) ?? Promise.resolve();
  const next = prev.then(work, work);
  tails.set(
    sessionId,
    next.then(() => undefined, () => undefined),
  );
  return next;
}

export async function defaultSpawnHarness(
  argv: string[],
  opts: { cwd?: string; env?: NodeJS.ProcessEnv },
): Promise<{ code: number; output: string }> {
  const proc = Bun.spawn(argv, {
    cwd: opts.cwd,
    env: opts.env ?? process.env,
    stdout: "pipe",
    stderr: "pipe",
  });
  const [code, stdout, stderr] = await Promise.all([
    proc.exited,
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
  ]);
  return { code: code ?? 1, output: `${stdout}${stderr}` };
}

export async function runSessionHarness(
  session: SessionRecord,
  work: { prompt?: string; event?: unknown } | undefined,
  deps: {
    spawn?: SpawnHarness;
    env?: NodeJS.ProcessEnv;
  } = {},
): Promise<HarnessRunResult> {
  if (!session.fs) throw new Error(`session ${session.id} has no filesystem`);
  const harness = readHarnessJson(session.fs.homeDir);
  const command = buildHarnessArgv(harness.run, work, session.id);
  const secrets = agencySessionSecrets(session.agent, deps.env ?? process.env);
  const argv = bwrapEnterArgs({
    ...session.fs,
    command,
    clearEnv: true,
    env: {
      ...secrets,
      CI_PROJECT_DIR: "/home/agent/workdir",
      NODE_PATH: "/lib/node_modules",
    },
  });
  const spawned = await (deps.spawn ?? defaultSpawnHarness)(argv, {
    cwd: session.fs.workdirHostPath,
  });
  return {
    code: spawned.code,
    stopReason: spawned.code === 0 ? "end_turn" : "error",
    output: spawned.output,
  };
}

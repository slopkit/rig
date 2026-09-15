import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { GUEST_HOME, bwrapEnterArgs } from "./bwrap.ts";
import { applySecretGuard } from "./secret-guard.ts";
import type { SessionRecord } from "./backends/types.ts";
import { runtimeLog } from "./log.ts";
import {
  getAcpWork,
  primaryWorkService,
  readServicesJson,
} from "./session-services.ts";
import { getSessionLogStore, type ProcessChannel, type SessionLogStore } from "./session-logs.ts";

export type HarnessJson =
  | { mode?: "run"; run: string[] }
  | { mode: "service"; service?: string };

export type HarnessRunResult = {
  code: number;
  stopReason: "end_turn" | "error";
  output: string;
  /** ACP-shaped session updates from the work service. Opaque to the runner. */
  updates?: unknown[];
  /** True when updates were already delivered via `onUpdate` during the POST. */
  streamedUpdates?: boolean;
};

export type SpawnHarness = (
  argv: string[],
  opts: {
    cwd?: string;
    env?: NodeJS.ProcessEnv;
    sessionId?: string;
    logs?: SessionLogStore;
  },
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
  "SLACK_SIGNING_SECRET",
  "SLACK_BOT_TOKEN",
] as const;

export function readHarnessJson(homeDir: string): HarnessJson {
  const path = join(homeDir, "harness.json");
  if (!existsSync(path)) {
    throw new Error(`harness.json not found in ${homeDir}`);
  }
  const parsed = JSON.parse(readFileSync(path, "utf8")) as {
    mode?: unknown;
    run?: unknown;
    service?: unknown;
  };
  if (parsed.mode === "service") {
    if (parsed.service !== undefined && typeof parsed.service !== "string") {
      throw new Error("harness.json: service must be a string");
    }
    return {
      mode: "service",
      ...(parsed.service !== undefined ? { service: parsed.service } : {}),
    };
  }
  if (!Array.isArray(parsed.run) || parsed.run.some((x) => typeof x !== "string")) {
    throw new Error("harness.json: run must be a string array");
  }
  return { run: parsed.run };
}

export function harnessProcessId(
  harness: HarnessJson,
  command: string[],
): string {
  if (harness.mode === "service") return `harness:${harness.service ?? "flue"}`;
  const joined = command.join(" ");
  if (/\bclaude\b/.test(joined)) return "harness:claude";
  if (/\bopencode\b/.test(joined)) return "harness:opencode";
  return "harness:run";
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

/**
 * CI-shaped MR vars for Agency tools (`toolContextFromEnv`, memory, etc.).
 * Taken from session `work.event` that the runtime sets on create.
 */
export function agencyMrEnvFromWork(
  work: { event?: unknown } | undefined,
): Record<string, string> {
  const event = work?.event;
  if (!event || typeof event !== "object" || event === null) return {};
  const rec = event as Record<string, unknown>;
  const out: Record<string, string> = {};
  if (typeof rec.projectId === "string" && rec.projectId) {
    out.CI_PROJECT_ID = rec.projectId;
  } else if (typeof rec.projectId === "number" && Number.isFinite(rec.projectId)) {
    out.CI_PROJECT_ID = String(rec.projectId);
  }
  if (typeof rec.mrIid === "number" && Number.isFinite(rec.mrIid)) {
    out.CI_MERGE_REQUEST_IID = String(rec.mrIid);
  } else   if (typeof rec.mrIid === "string" && /^\d+$/.test(rec.mrIid)) {
    out.CI_MERGE_REQUEST_IID = rec.mrIid;
  }
  if (typeof rec.projectPath === "string" && rec.projectPath.trim()) {
    const path = rec.projectPath.trim();
    out.CI_PROJECT_PATH = path;
    const slash = path.lastIndexOf("/");
    if (slash > 0) out.CI_PROJECT_NAMESPACE = path.slice(0, slash);
  }
  if (typeof rec.namespace === "string" && rec.namespace.trim()) {
    out.CI_PROJECT_NAMESPACE = rec.namespace.trim();
  }
  return out;
}

/**
 * Harness-agnostic rule: a `./`-prefixed entry in `run` resolves against the
 * session home (`./harness/opencode/run.sh` → `/home/agent/harness/opencode/run.sh`),
 * because the runner executes inside bwrap where the host home path does not
 * exist. Bare names (`flue-agent-server`, `bash`) and absolute paths pass
 * through unchanged.
 */
export function resolveHarnessRun(
  run: string[],
  guestHome: string = GUEST_HOME,
): string[] {
  return run.map((part) =>
    part.startsWith("./")
      ? `${guestHome}/${part.slice(2)}`
      : part
  );
}

export function buildHarnessArgv(
  run: string[],
  work: { prompt?: string; event?: unknown } | undefined,
  fallbackConversationId?: string,
): string[] {
  const argv = [...run];
  const event = work?.event;
  const conversationId = conversationIdFromWork(work, fallbackConversationId);
  if (conversationId) argv.push("--id", conversationId);
  if (work?.prompt !== undefined) argv.push("--message", work.prompt);
  if (event !== undefined) argv.push("--data", JSON.stringify(event));
  return argv;
}

function conversationIdFromWork(
  work: { prompt?: string; event?: unknown } | undefined,
  fallbackConversationId: string,
): string {
  const event = work?.event;
  return event && typeof event === "object" && event !== null &&
      "conversationId" in event && typeof event.conversationId === "string"
    ? event.conversationId
    : fallbackConversationId;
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
  opts: {
    cwd?: string;
    env?: NodeJS.ProcessEnv;
    sessionId?: string;
    logs?: SessionLogStore;
  },
): Promise<{ code: number; output: string }> {
  const proc = Bun.spawn(argv, {
    cwd: opts.cwd,
    env: opts.env ?? process.env,
    stdout: "pipe",
    stderr: "pipe",
  });
  const logs = opts.logs ?? (opts.sessionId ? getSessionLogStore() : null);
  const [code, stdout, stderr] = await Promise.all([
    proc.exited,
    pumpHarnessStream(proc.stdout, opts.sessionId, "stdout", logs),
    pumpHarnessStream(proc.stderr, opts.sessionId, "stderr", logs),
  ]);
  return { code: code ?? 1, output: `${stdout}${stderr}` };
}

async function pumpHarnessStream(
  stream: ReadableStream<Uint8Array> | null | undefined,
  sessionId: string | undefined,
  channel: ProcessChannel,
  logs: SessionLogStore | null,
): Promise<string> {
  if (!stream) return "";
  const reader = stream.getReader();
  const decoder = new TextDecoder();
  let all = "";
  const emit = (text: string) => {
    if (!text) return;
    all += text;
    if (logs && sessionId) {
      logs.append(sessionId, {
        stream: "process",
        channel,
        category: "harness",
        text,
      });
    }
  };
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value?.byteLength) continue;
      emit(decoder.decode(value, { stream: true }));
    }
    emit(decoder.decode());
  } catch {
    /* process exited / stream closed */
  }
  return all;
}

/** Safe harness argv for logs — redact --message body. */
export function summarizeHarnessCommand(command: string[]): string {
  const out: string[] = [];
  for (let i = 0; i < command.length; i++) {
    const part = command[i]!;
    if (part === "--message") {
      const msg = command[i + 1] ?? "";
      out.push("--message", `<${Buffer.byteLength(msg, "utf8")} bytes>`);
      i += 1;
      continue;
    }
    if (part === "--data") {
      const data = command[i + 1] ?? "";
      out.push("--data", `<${Buffer.byteLength(data, "utf8")} bytes>`);
      i += 1;
      continue;
    }
    out.push(part);
  }
  return out.join(" ");
}

/** Cap on a single service prompt, so a wedged agent cannot block forever. */
export function serviceWorkTimeoutMs(
  env: NodeJS.ProcessEnv = process.env,
): number {
  const raw = Number(env.RIG_SERVICE_WORK_TIMEOUT_MS);
  return Number.isFinite(raw) && raw > 0 ? raw : 10 * 60_000;
}

function describeError(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export async function deliverHttpWork(
  url: string,
  body: { conversationId: string; message: string; data?: unknown },
  opts: {
    timeoutMs?: number;
    onUpdate?: (update: unknown) => void;
  } = {},
): Promise<HarnessRunResult> {
  let res: Response;
  try {
    res = await fetch(url, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/x-ndjson, application/json",
      },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(opts.timeoutMs ?? serviceWorkTimeoutMs()),
    });
  } catch (error) {
    return {
      code: 1,
      stopReason: "error",
      output: `work POST to ${url} failed: ${describeError(error)}`,
    };
  }
  if (isNdjsonResponse(res)) {
    try {
      return await readNdjsonWork(res, opts.onUpdate);
    } catch (error) {
      return {
        code: res.ok ? 1 : res.status,
        stopReason: "error",
        output:
          `work POST to ${url} returned ${res.status} with an unreadable body: ` +
          describeError(error),
      };
    }
  }
  let json: WorkProtocolResult;
  try {
    json = (await res.json()) as WorkProtocolResult;
  } catch (error) {
    return {
      code: res.ok ? 1 : res.status,
      stopReason: "error",
      output:
        `work POST to ${url} returned ${res.status} with an unreadable body: ` +
        describeError(error),
    };
  }
  return workResultFromRecord(res, json);
}

type WorkProtocolResult = {
  ok?: boolean;
  stopReason?: "end_turn" | "error";
  output?: string;
  code?: number;
  updates?: unknown;
};

function isNdjsonResponse(res: Response): boolean {
  const type = res.headers.get("content-type") ?? "";
  return type.includes("application/x-ndjson") || type.includes("application/ndjson");
}

async function readNdjsonWork(
  res: Response,
  onUpdate?: (update: unknown) => void,
): Promise<HarnessRunResult> {
  const reader = res.body?.getReader();
  if (!reader) {
    throw new Error("empty body");
  }
  const decoder = new TextDecoder();
  const collected: unknown[] = [];
  let final: WorkProtocolResult = {};
  let buf = "";
  for (;;) {
    const { done, value } = await reader.read();
    buf += decoder.decode(value ?? new Uint8Array(), { stream: !done });
    const lines = buf.split("\n");
    if (!done) {
      buf = lines.pop() ?? "";
    } else {
      buf = "";
    }
    for (const line of lines) {
      const trimmed = line.trim();
      if (!trimmed) continue;
      const rec = JSON.parse(trimmed) as WorkProtocolResult & { update?: unknown };
      if (rec.update !== undefined) {
        collected.push(rec.update);
        onUpdate?.(rec.update);
        continue;
      }
      final = rec;
      const extras = workUpdates(rec.updates);
      if (extras) {
        for (const update of extras) {
          collected.push(update);
          onUpdate?.(update);
        }
      }
    }
    if (done) break;
  }
  const streamed = collected.length > 0;
  return {
    ...workResultFromRecord(res, {
      ...final,
      updates: collected.length > 0 ? collected : undefined,
    }),
    ...(streamed ? { streamedUpdates: true } : {}),
  };
}

function workResultFromRecord(
  res: Response,
  json: WorkProtocolResult,
): HarnessRunResult {
  const updates = workUpdates(json.updates);
  if (!res.ok || json.ok === false) {
    return {
      code: json.code ?? res.status,
      stopReason: "error",
      output: json.output ?? `work POST failed ${res.status}`,
      ...(updates ? { updates } : {}),
    };
  }
  return {
    code: json.code ?? 0,
    stopReason: json.stopReason ?? "end_turn",
    output: json.output ?? "",
    ...(updates ? { updates } : {}),
  };
}

function workUpdates(value: unknown): unknown[] | undefined {
  return Array.isArray(value) && value.length > 0 ? value : undefined;
}

export async function runSessionHarness(
  session: SessionRecord,
  work: { prompt?: string; event?: unknown } | undefined,
  deps: {
    spawn?: SpawnHarness;
    env?: NodeJS.ProcessEnv;
    onUpdate?: (update: unknown) => void;
  } = {},
): Promise<HarnessRunResult> {
  if (!session.fs) throw new Error(`session ${session.id} has no filesystem`);
  const label = session.name ?? session.id;
  if (!existsSync(join(session.fs.homeDir, "harness.json"))) {
    // A composition with no harness layer has nothing to run — that is not a reason
    // to fail session create.
    runtimeLog(`session ${label} harness skipped — no harness.json`);
    return {
      code: 1,
      stopReason: "error",
      output: `no harness.json in ${session.fs.homeDir} — agent composition declares no harness runner`,
    };
  }
  const harness = readHarnessJson(session.fs.homeDir);
  if (harness.mode === "service") {
    const file = readServicesJson(session.fs.homeDir);
    if (!file) throw new Error("harness mode service but services.json missing");
    const svc = primaryWorkService(file);
    const message = work?.prompt ?? "";
    if (svc?.work?.kind === "acp") {
      const client = getAcpWork(session.id);
      if (!client) {
        return {
          code: 1,
          stopReason: "error",
          output: `no ACP work client for session ${session.id}`,
        };
      }
      return await client.prompt(message, {
        onUpdate: deps.onUpdate,
        timeoutMs: serviceWorkTimeoutMs(),
      });
    }
    if (svc?.work?.kind !== "http") {
      throw new Error("no http or acp work service in services.json");
    }
    runtimeLog(
      `session ${label} service work start url=${svc.work.url} ` +
        `messageBytes=${Buffer.byteLength(message, "utf8")}`,
    );
    const startedAt = Date.now();
    const result = await deliverHttpWork(
      svc.work.url,
      {
        conversationId: conversationIdFromWork(work, session.id),
        message,
        ...(work?.event !== undefined ? { data: work.event } : {}),
      },
      { onUpdate: deps.onUpdate },
    );
    runtimeLog(
      `session ${label} service work exit code=${result.code} ` +
        `ms=${Date.now() - startedAt} ` +
        `outputBytes=${Buffer.byteLength(result.output, "utf8")}`,
    );
    return result;
  }
  const command = buildHarnessArgv(
    resolveHarnessRun(harness.run),
    work,
    session.id,
  );
  runtimeLog(
    `session ${label} harness start cmd=${summarizeHarnessCommand(command)} ` +
      `cwd=${session.fs.workdirHostPath} root=${session.fs.rootStorePath}`,
  );
  const secrets = agencySessionSecrets(session.agent, deps.env ?? process.env);
  const mrEnv = agencyMrEnvFromWork(
    work?.event !== undefined ? { event: work.event } : session.work,
  );
  const processId = harnessProcessId(harness, command);
  const guard = await applySecretGuard({
    sessionId: session.id,
    homeDir: session.fs.homeDir,
    rootStorePath: session.fs.rootStorePath,
    processId,
    env: {
      ...secrets,
      ...mrEnv,
      CI_PROJECT_DIR: "/home/agent/workdir",
      CI_API_V4_URL: `https://${secrets.GITLAB_HOST || "gitlab.techtailors.net"}/api/v4`,
    },
  });
  const argv = bwrapEnterArgs({
    ...session.fs,
    command,
    clearEnv: true,
    env: guard.env,
    extraArgs: guard.extraArgs,
  });
  const started = Date.now();
  const spawned = await (deps.spawn ?? defaultSpawnHarness)(argv, {
    cwd: session.fs.workdirHostPath,
    sessionId: session.id,
  });
  runtimeLog(
    `session ${label} harness exit code=${spawned.code} ` +
      `ms=${Date.now() - started} outputBytes=${Buffer.byteLength(spawned.output, "utf8")}`,
  );
  return {
    code: spawned.code,
    stopReason: spawned.code === 0 ? "end_turn" : "error",
    output: spawned.output,
  };
}

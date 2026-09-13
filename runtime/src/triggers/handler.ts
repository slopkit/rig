/**
 * Trigger handler spawn.
 *
 * After auth + match + dedup, the webhook ingress fans out one `bun` child
 * process per matching trigger that declares a `handler`. Prompt-only triggers
 * are ignored here — `triggers/prompt.ts` owns session upsert.
 *
 * The supervisor is vendor-blind: it only knows the handler relative path
 * from `triggers.json` and the agent's secretspec values. Stdin is JSON
 * `{ headers, query, payload, body }`. Env is a minimal host allowlist plus the
 * agent's secretspec values. cwd is the materialized agent root. A handler that
 * exits non-zero is logged and does not fail sibling triggers or change the 202.
 *
 * When the caller resolved a target session (`logs` + `sessionId`), the child's
 * stdout/stderr is teed onto that session as `trigger` process frames, so the
 * Process tab shows the handler without `kubectl logs`.
 */
import { join } from "node:path";

import type { ProcessChannel, SessionLogStore } from "../session-logs.ts";
import type { TriggersFile } from "./catalog.ts";

export type HandlerSpawnOptions = {
  /** Materialized agent home (cwd for the child, base for the handler path). */
  home: string;
  /** Handler path relative to `home` (from `triggers.json`). */
  handlerRelPath: string;
  /** Secretspec values, on top of the host env allowlist. */
  secrets: Record<string, string>;
  /** JSON string written to the child's stdin. */
  stdin: string;
  /** Hard cap before the child is killed. Defaults to 10s. */
  timeoutMs?: number;
  /** Sink for non-zero exit / timeout notices. Defaults to console.error. */
  log?: (msg: string) => void;
  /** Tee the child's stdout/stderr onto this session. */
  logs?: SessionLogStore;
  sessionId?: string;
};

export type HandlerSpawnResult = {
  exitCode: number | null;
  timedOut: boolean;
};

const DEFAULT_TIMEOUT_MS = 10_000;

/**
 * Host variables a handler may see. Session processes run with `--clearenv`
 * (AGENTS.md), so a webhook handler does not inherit the supervisor's
 * environment either — its own tokens come from the agent's secretspec.
 */
const ENV_ALLOWLIST = ["PATH", "HOME", "TERM"] as const;

function handlerEnv(secrets: Record<string, string>): Record<string, string> {
  const env: Record<string, string> = {};
  for (const name of ENV_ALLOWLIST) {
    const value = process.env[name];
    if (value !== undefined) env[name] = value;
  }
  return { ...env, ...secrets };
}

/**
 * Spawn `bun <home>/<handlerRelPath>` with stdin JSON, secrets in env, cwd=home.
 * Writes the stdin JSON, waits for exit, and kills the child on timeout. A
 * non-zero exit (or timeout) is logged via `log` and never throws — the caller
 * returns 202 regardless.
 *
 * With `logs` + `sessionId` the child's stdout/stderr is teed onto the session
 * as `trigger` frames, so a webhook's handler work shows up in the Process tab.
 * Without them stdio is inherited, which is the only place handler output can go
 * when the request targeted no session.
 */
export async function spawnHandler(
  opts: HandlerSpawnOptions,
): Promise<HandlerSpawnResult> {
  const timeoutMs = opts.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const log = opts.log ?? ((m: string) => console.error(m));
  const handlerPath = join(opts.home, opts.handlerRelPath);
  const sink =
    opts.logs && opts.sessionId
      ? { logs: opts.logs, sessionId: opts.sessionId }
      : undefined;

  const proc = Bun.spawn(["bun", handlerPath], {
    stdin: "pipe",
    stdout: sink ? "pipe" : "inherit",
    stderr: sink ? "pipe" : "inherit",
    env: handlerEnv(opts.secrets),
    cwd: opts.home,
  });

  const pumps = sink
    ? [
        pumpHandlerStream(proc.stdout, sink, "stdout"),
        pumpHandlerStream(proc.stderr, sink, "stderr"),
      ]
    : [];

  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    try {
      proc.kill();
    } catch {
      /* already dead */
    }
    const msg = `[rig-runtime] trigger handler '${opts.handlerRelPath}' timed out after ${timeoutMs}ms and was killed`;
    log(msg);
    appendTrigger(sink, `${msg}\n`);
  }, timeoutMs);

  try {
    if (proc.stdin) {
      proc.stdin.write(opts.stdin);
      await proc.stdin.end();
    }
    const exitCode = await proc.exited;
    await Promise.all(pumps);
    if (!timedOut) {
      const msg = `[rig-runtime] trigger handler '${opts.handlerRelPath}' exited with code ${exitCode}`;
      if (exitCode !== 0) log(msg);
      appendTrigger(sink, `${msg}\n`);
    }
    return { exitCode, timedOut };
  } finally {
    clearTimeout(timer);
  }
}

type HandlerLogSink = { logs: SessionLogStore; sessionId: string };

function appendTrigger(sink: HandlerLogSink | undefined, text: string): void {
  if (!sink) return;
  sink.logs.append(sink.sessionId, {
    stream: "process",
    channel: "stdout",
    category: "trigger",
    text,
  });
}

async function pumpHandlerStream(
  stream: ReadableStream<Uint8Array> | null | undefined,
  sink: HandlerLogSink,
  channel: ProcessChannel,
): Promise<void> {
  if (!stream) return;
  const reader = stream.getReader();
  const decoder = new TextDecoder();
  const emit = (text: string) => {
    if (!text) return;
    sink.logs.append(sink.sessionId, {
      stream: "process",
      channel,
      category: "trigger",
      text,
    });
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
}

/**
 * Fan out: run every trigger in `triggers.json` whose `provider`+`kind` matches
 * the request and that declares a `handler`. Prompt-only triggers are
 * skipped. `:trigger` route params (when present) narrow to one trigger name.
 *
 * Each handler runs concurrently; a non-zero exit in one does not stop the
 * others. The returned promise resolves once all handlers have finished (or
 * timed out) so the caller can return a single 202.
 */
export async function runMatchingHandlers(args: {
  home: string;
  triggers: TriggersFile["triggers"];
  providerId: string;
  matchedKindNames: string[];
  routeParams?: Record<string, string>;
  secrets: Record<string, string>;
  stdin: string;
  timeoutMs?: number;
  log?: (msg: string) => void;
  /** Tee every handler's stdout/stderr onto this session as `trigger` frames. */
  logs?: SessionLogStore;
  sessionId?: string;
}): Promise<void> {
  const triggerParam = args.routeParams?.trigger;
  const targets = args.triggers.filter((t) => {
    if (t.provider !== args.providerId) return false;
    if (!args.matchedKindNames.includes(t.kind)) return false;
    if (!t.handler) return false;
    if (triggerParam !== undefined && t.name !== triggerParam) return false;
    return true;
  });

  await Promise.all(
    targets.map((t) =>
      spawnHandler({
        home: args.home,
        handlerRelPath: t.handler!,
        secrets: args.secrets,
        stdin: args.stdin,
        timeoutMs: args.timeoutMs,
        log: args.log,
        logs: args.logs,
        sessionId: args.sessionId,
      }),
    ),
  );
}


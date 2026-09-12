/**
 * Trigger handler spawn.
 *
 * After auth + match + dedup, the webhook ingress fans out one `bun` child
 * process per matching trigger that declares a `handler`. Prompt-only
 * triggers are ignored here (Task 8 owns session upsert / Mustache prompts).
 *
 * The supervisor is vendor-blind: it only knows the handler relative path
 * from `triggers.json` and the agent's secretspec values. Stdin is JSON
 * `{ headers, query, payload, body }`. Env is a minimal host allowlist plus the
 * agent's secretspec values. cwd is the materialized agent root. A handler that
 * exits non-zero is logged and does not fail sibling triggers or change the 202.
 */
import { join } from "node:path";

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
 */
export async function spawnHandler(
  opts: HandlerSpawnOptions,
): Promise<HandlerSpawnResult> {
  const timeoutMs = opts.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const log = opts.log ?? ((m: string) => console.error(m));
  const handlerPath = join(opts.home, opts.handlerRelPath);

  const proc = Bun.spawn(["bun", handlerPath], {
    stdin: "pipe",
    env: handlerEnv(opts.secrets),
    cwd: opts.home,
  });

  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    try {
      proc.kill();
    } catch {
      /* already dead */
    }
    log(
      `[rig-runtime] trigger handler '${opts.handlerRelPath}' timed out after ${timeoutMs}ms and was killed`,
    );
  }, timeoutMs);

  try {
    if (proc.stdin) {
      proc.stdin.write(opts.stdin);
      await proc.stdin.end();
    }
    const exitCode = await proc.exited;
    if (!timedOut && exitCode !== 0) {
      log(
        `[rig-runtime] trigger handler '${opts.handlerRelPath}' exited with code ${exitCode}`,
      );
    }
    return { exitCode, timedOut };
  } finally {
    clearTimeout(timer);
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
      }),
    ),
  );
}


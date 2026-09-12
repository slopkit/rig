/**
 * Trigger handler spawn.
 *
 * After auth + match + dedup, the webhook ingress fans out one `bun` child
 * process per matching trigger that declares a `handler`. Prompt-only
 * triggers are ignored here (Task 8 owns session upsert / Mustache prompts).
 *
 * The supervisor is vendor-blind: it only knows the handler relative path
 * from `triggers.json` and the agent's secretspec values. Stdin is JSON
 * `{ headers, query, payload, body }`. Env is `process.env` plus the agent's
 * secretspec values. cwd is the materialized agent root. A handler that exits
 * non-zero is logged and does not fail sibling triggers or change the 202.
 */
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

import type { TriggersFile } from "./catalog.ts";

export type HandlerSpawnOptions = {
  /** Materialized agent home (cwd for the child, base for the handler path). */
  home: string;
  /** Handler path relative to `home` (from `triggers.json`). */
  handlerRelPath: string;
  /** Secretspec values injected on top of `process.env`. */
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
  const env = { ...process.env, ...opts.secrets };

  const proc = Bun.spawn(["bun", handlerPath], {
    stdin: "pipe",
    env,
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

/**
 * Read the env names declared across the materialized secretspec manifest and
 * its `extends` chain (`secrets/<layer>.secretspec.toml`). Each layer file's
 * `[profiles.default]` section lists `ENV_NAME = { ... }` entries. Returns the
 * union, de-duplicated, in declaration order. Returns `[]` when no manifest is
 * present (package-less agents / test fixtures).
 *
 * The runtime stays out of the secretspec SDK: it only needs the key names so
 * it can ask `deps.secretsFor` for each value. No secret values live on disk.
 */
export function readSecretNames(home: string): string[] {
  const manifest = join(home, "secretspec.toml");
  if (!existsSync(manifest)) return [];
  const out: string[] = [];
  const seen = new Set<string>();
  const push = (name: string) => {
    if (!seen.has(name)) {
      seen.add(name);
      out.push(name);
    }
  };

  const manifestText = readFileSync(manifest, "utf8");
  const extendsBlock = manifestText.match(/extends\s*=\s*\[([^\]]*)\]/s);
  if (extendsBlock) {
    for (const m of extendsBlock[1].matchAll(/"([^"]+)"/g)) {
      const rel = m[1]!;
      const layerPath = rel.startsWith("/")
        ? rel
        : join(home, rel.replace(/^\.\//, ""));
      collectLayerSecretNames(layerPath, push);
    }
  }
  return out;
}

function collectLayerSecretNames(
  path: string,
  push: (name: string) => void,
): void {
  if (!existsSync(path)) return;
  const text = readFileSync(path, "utf8");
  const section = text.match(/\[profiles\.default\]([\s\S]*?)(?=\n\[|$)/);
  if (!section) return;
  for (const line of section[1].split("\n")) {
    const m = line.match(/^([A-Z][A-Z0-9_]*)\s*=/);
    if (m) push(m[1]!);
  }
}

/**
 * Resolve all secretspec values for an agent via `secretsFor`. Names come from
 * the materialized manifest (`readSecretNames`); values come from the injected
 * `secretsFor` dep (the secretspec SDK in production, a stub in tests). Only
 * non-empty values are passed to the handler env.
 */
export function resolveHandlerSecrets(
  home: string,
  agent: string,
  secretsFor: (agent: string, env: string) => string | undefined,
): Record<string, string> {
  const out: Record<string, string> = {};
  for (const name of readSecretNames(home)) {
    const value = secretsFor(agent, name);
    if (value && value.length > 0) out[name] = value;
  }
  return out;
}

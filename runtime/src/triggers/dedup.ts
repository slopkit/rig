/**
 * Webhook dedup store.
 *
 * Table `webhook_dedup(agent, kind, key, at)` lives in `$RIG_DATA_DIR/rigdb.sqlite`
 * (or a sibling file under the same dir). The dedup key for a kind is the
 * `dedup.header` value when that header is present, else the `dedup.payload`
 * JSON path value. If neither resolves, the event is not a duplicate.
 *
 * Tests must not clobber the user's real db — set `RIG_DATA_DIR` to a temp dir
 * before exercising dedup. The DB is opened lazily and cached per path so
 * distinct `RIG_DATA_DIR` values get distinct connections.
 */
import { Database } from "bun:sqlite";
import { mkdirSync } from "node:fs";
import { join } from "node:path";

import { kitDataDir } from "../session-fs.ts";
import { resolveJsonPath } from "./match.ts";
import type { ProviderKind } from "./catalog.ts";

const dbs = new Map<string, Database>();

function dbPath(): string {
  return join(kitDataDir(), "rigdb.sqlite");
}

function getDb(): Database {
  const path = dbPath();
  const existing = dbs.get(path);
  if (existing) return existing;
  mkdirSync(kitDataDir(), { recursive: true });
  const db = new Database(path, { create: true });
  db.run(
    `CREATE TABLE IF NOT EXISTS webhook_dedup (
      agent TEXT NOT NULL,
      kind TEXT NOT NULL,
      key TEXT NOT NULL,
      at INTEGER NOT NULL,
      PRIMARY KEY (agent, kind, key)
    )`,
  );
  dbs.set(path, db);
  return db;
}

export type DedupContext = {
  headers: Record<string, string>;
  payload: unknown;
};

/**
 * Resolve the dedup key for a kind. Returns `undefined` when no key resolves,
 * meaning the event must not be treated as a duplicate.
 */
export function dedupKey(
  kind: ProviderKind,
  ctx: DedupContext,
): string | undefined {
  const dedup = kind.dedup;
  if (!dedup) return undefined;
  if (dedup.header) {
    const val = ctx.headers[dedup.header.toLowerCase()];
    if (val !== undefined) return val;
  }
  if (dedup.payload) {
    const val = resolveJsonPath(ctx.payload, dedup.payload);
    if (val !== undefined) return val;
  }
  return undefined;
}

/** Whether `(agent, kind, key)` was already accepted. */
export function isDuplicate(agent: string, kind: string, key: string): boolean {
  const db = getDb();
  const row = db
    .query("SELECT 1 FROM webhook_dedup WHERE agent = ? AND kind = ? AND key = ?")
    .get(agent, kind, key);
  return row !== null && row !== undefined;
}

/** Record `(agent, kind, key)` as accepted. Idempotent on conflict. */
export function recordDedup(agent: string, kind: string, key: string): void {
  const db = getDb();
  db.run(
    "INSERT OR IGNORE INTO webhook_dedup (agent, kind, key, at) VALUES (?, ?, ?, ?)",
    agent,
    kind,
    key,
    Date.now(),
  );
}

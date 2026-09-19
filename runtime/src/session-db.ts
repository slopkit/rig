import { Database } from "bun:sqlite";
import { mkdirSync } from "node:fs";
import { join } from "node:path";

import type { SessionRecord } from "./backends/types.ts";
import { kitDataDir } from "./session-fs.ts";

export type TurnState = "idle" | "in_flight";

export type SessionRow = {
  record: SessionRecord;
  turnState: TurnState;
};

const dbs = new Map<string, Database>();

function dbPath(dataDir?: string): string {
  return join(dataDir ?? kitDataDir(), "rigdb.sqlite");
}

export function openSessionDb(dataDir?: string): Database {
  const path = dbPath(dataDir);
  const existing = dbs.get(path);
  if (existing) return existing;

  const dir = dataDir ?? kitDataDir();
  mkdirSync(dir, { recursive: true });
  const db = new Database(path, { create: true });
  try {
    db.query("SELECT 1").get();
  } catch (err) {
    throw err;
  }
  db.run(
    `CREATE TABLE IF NOT EXISTS sessions (
      id TEXT PRIMARY KEY,
      name TEXT UNIQUE,
      agent TEXT NOT NULL,
      backend TEXT NOT NULL,
      status TEXT NOT NULL,
      created_at TEXT NOT NULL,
      error TEXT,
      work_json TEXT,
      turn_state TEXT NOT NULL,
      record_json TEXT NOT NULL
    )`,
  );
  dbs.set(path, db);
  return db;
}

function recordJsonForUpsert(record: SessionRecord): string {
  const {
    id: _id,
    name: _name,
    agent: _agent,
    backend: _backend,
    status: _status,
    createdAt: _createdAt,
    error: _error,
    work: _work,
    progress: _progress,
    transfer: _transfer,
    ...extra
  } = record;
  return JSON.stringify(extra);
}

function rowToSessionRow(row: {
  id: string;
  name: string | null;
  agent: string;
  backend: string;
  status: string;
  created_at: string;
  error: string | null;
  work_json: string | null;
  turn_state: string;
  record_json: string;
}): SessionRow {
  const extra = JSON.parse(row.record_json) as SessionRecord;
  const record: SessionRecord = {
    ...extra,
    id: row.id,
    name: row.name ?? undefined,
    agent: row.agent,
    backend: row.backend as SessionRecord["backend"],
    status: row.status as SessionRecord["status"],
    createdAt: row.created_at,
    work: row.work_json ? JSON.parse(row.work_json) : extra.work,
    ...(row.error ? { error: row.error } : { error: undefined }),
  };
  delete record.progress;
  delete record.transfer;
  return {
    record,
    turnState: row.turn_state as TurnState,
  };
}

export function upsertSessionRow(row: SessionRow, dataDir?: string): void {
  const db = openSessionDb(dataDir);
  const { record, turnState } = row;
  db.run(
    `INSERT INTO sessions (
      id, name, agent, backend, status, created_at, error, work_json, turn_state, record_json
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    ON CONFLICT(id) DO UPDATE SET
      name = excluded.name,
      agent = excluded.agent,
      backend = excluded.backend,
      status = excluded.status,
      created_at = excluded.created_at,
      error = excluded.error,
      work_json = excluded.work_json,
      turn_state = excluded.turn_state,
      record_json = excluded.record_json`,
    record.id,
    record.name ?? null,
    record.agent,
    record.backend,
    record.status,
    record.createdAt,
    record.error ?? null,
    record.work ? JSON.stringify(record.work) : null,
    turnState,
    recordJsonForUpsert(record),
  );
}

export function deleteSessionRow(id: string, dataDir?: string): void {
  const db = openSessionDb(dataDir);
  db.run("DELETE FROM sessions WHERE id = ?", id);
}

export function loadSessionRows(dataDir?: string): SessionRow[] {
  const db = openSessionDb(dataDir);
  const rows = db
    .query(
      "SELECT id, name, agent, backend, status, created_at, error, work_json, turn_state, record_json FROM sessions",
    )
    .all() as Array<{
    id: string;
    name: string | null;
    agent: string;
    backend: string;
    status: string;
    created_at: string;
    error: string | null;
    work_json: string | null;
    turn_state: string;
    record_json: string;
  }>;
  return rows.map(rowToSessionRow);
}

import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { SessionRecord } from "../src/backends/types.ts";
import {
  deleteSessionRow,
  loadSessionRows,
  openSessionDb,
  upsertSessionRow,
} from "../src/session-db.ts";

function sample(overrides: Partial<SessionRecord> = {}): SessionRecord {
  return {
    id: "s1",
    name: "deepwriter",
    agent: "deepwriter@latest",
    backend: "nix",
    status: "running",
    createdAt: "2026-09-19T12:00:00.000Z",
    work: { prompt: "hello" },
    fs: {
      homeDir: "/data/sessions/s1/home",
      workdirHostPath: "/data/workdirs/s1",
      rootStorePath: "/nix/store/root",
    },
    attachUrl: "/v1/sessions/s1/attach",
    progress: "should-not-persist",
    ...overrides,
  };
}

describe("session-db", () => {
  let dataDir: string;
  beforeEach(() => {
    dataDir = mkdtempSync(join(tmpdir(), "rig-session-db-"));
  });
  afterEach(() => {
    rmSync(dataDir, { recursive: true, force: true });
  });

  test("upsert then load; columns win; progress omitted", () => {
    upsertSessionRow(
      {
        record: sample({
          name: "from-record",
          status: "failed",
        }),
        turnState: "in_flight",
      },
      dataDir,
    );
    const rows = loadSessionRows(dataDir);
    expect(rows).toHaveLength(1);
    expect(rows[0]!.turnState).toBe("in_flight");
    expect(rows[0]!.record.name).toBe("from-record");
    expect(rows[0]!.record.status).toBe("failed");
    expect(rows[0]!.record.work?.prompt).toBe("hello");
    expect(rows[0]!.record.fs?.homeDir).toBe("/data/sessions/s1/home");
    expect(rows[0]!.record.progress).toBeUndefined();
  });

  test("delete removes the row", () => {
    upsertSessionRow({ record: sample(), turnState: "idle" }, dataDir);
    deleteSessionRow("s1", dataDir);
    expect(loadSessionRows(dataDir)).toEqual([]);
  });

  test("openSessionDb throws when the path cannot be a database", () => {
    const blocked = join(dataDir, "rigdb.sqlite");
    writeFileSync(blocked, "");
    // replace file with a directory after first create — use a file that is not sqlite
    rmSync(blocked);
    writeFileSync(blocked, "not-a-database");
    expect(() => openSessionDb(dataDir)).toThrow();
  });
});

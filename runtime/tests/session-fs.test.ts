import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import { mkdtempSync, rmSync, existsSync, writeFileSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { kitDataDir, sessionFsLayout, prepareSessionFs } from "../src/session-fs.ts";

describe("session-fs", () => {
  let data: string;
  beforeEach(() => {
    data = mkdtempSync(join(tmpdir(), "kit-data-"));
    process.env.KIT_DATA_DIR = data;
  });
  afterEach(() => {
    rmSync(data, { recursive: true, force: true });
    delete process.env.KIT_DATA_DIR;
  });

  test("layout paths under KIT_DATA_DIR/sessions/<id>", () => {
    const l = sessionFsLayout("abc");
    expect(l.sessionDir).toBe(join(data, "sessions", "abc"));
    expect(l.homeDir).toBe(join(data, "sessions", "abc", "home"));
    expect(l.workdirDir).toBe(join(data, "sessions", "abc", "workdir"));
  });

  test("prepareSessionFs seeds home from materialize and binds host workdir", async () => {
    const mat = mkdtempSync(join(tmpdir(), "mat-"));
    writeFileSync(join(mat, "stack.json"), '{"name":"t"}');
    mkdirSync(join(mat, "skills"), { recursive: true });
    const hostWd = mkdtempSync(join(tmpdir(), "wd-"));
    writeFileSync(join(hostWd, "README"), "hi");
    const root = mkdtempSync(join(tmpdir(), "root-"));
    const prepared = await prepareSessionFs({
      sessionId: "s1",
      workdir: { kind: "host", path: hostWd },
      rootStorePath: root,
      materializeStorePath: mat,
    });
    expect(existsSync(join(prepared.homeDir, "stack.json"))).toBe(true);
    expect(existsSync(join(prepared.homeDir, "workdir"))).toBe(false);
    expect(prepared.workdirHostPath).toBe(hostWd);
    expect(readFileSync(sessionFsLayout("s1").rootPathFile, "utf8").trim()).toBe(root);
  });
});

import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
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

  test("prepareSessionFs leaves the home writable after a read-only store copy", async () => {
    const mat = mkdtempSync(join(tmpdir(), "mat-"));
    mkdirSync(join(mat, "skills", "demo"), { recursive: true });
    writeFileSync(join(mat, "skills", "demo", "SKILL.md"), "# demo");
    writeFileSync(join(mat, "mcp.json"), "{}");
    // Mimic /nix/store permissions: read-only files inside read-only dirs.
    chmodSync(join(mat, "skills", "demo", "SKILL.md"), 0o444);
    chmodSync(join(mat, "mcp.json"), 0o444);
    chmodSync(join(mat, "skills", "demo"), 0o555);
    chmodSync(join(mat, "skills"), 0o555);

    const hostWd = mkdtempSync(join(tmpdir(), "wd-"));
    const root = mkdtempSync(join(tmpdir(), "root-"));
    try {
      const prepared = await prepareSessionFs({
        sessionId: "writable",
        workdir: { kind: "host", path: hostWd },
        rootStorePath: root,
        materializeStorePath: mat,
      });

      writeFileSync(join(prepared.homeDir, ".bash_history"), "echo hi\n");
      writeFileSync(join(prepared.homeDir, "mcp.json"), '{"mcpServers":{}}');
      writeFileSync(join(prepared.homeDir, "skills", "demo", "SKILL.md"), "# edited");
      writeFileSync(join(prepared.homeDir, "skills", "demo", "notes.md"), "scratch");

      expect(readFileSync(join(prepared.homeDir, "skills", "demo", "SKILL.md"), "utf8")).toBe(
        "# edited",
      );
    } finally {
      chmodSync(join(mat, "skills"), 0o755);
      chmodSync(join(mat, "skills", "demo"), 0o755);
      rmSync(mat, { recursive: true, force: true });
      rmSync(hostWd, { recursive: true, force: true });
      rmSync(root, { recursive: true, force: true });
    }
  });
});

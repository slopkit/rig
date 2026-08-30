import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import { mkdirSync, rmSync, readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import {
  materializeOpenCodeHooks,
  type PortableHook,
} from "../../src/lib/hooks/opencode.ts";

const OUT = join(tmpdir(), `kit-opencode-hooks-${process.pid}`);

describe("materializeOpenCodeHooks", () => {
  beforeEach(() => {
    rmSync(OUT, { recursive: true, force: true });
    mkdirSync(OUT, { recursive: true });
  });
  afterEach(() => {
    rmSync(OUT, { recursive: true, force: true });
  });

  test("writes plugin with tool.execute.before for tool.before", () => {
    const hooks: PortableHook[] = [
      {
        id: "tool.before",
        command: "echo pre-tool",
        layer: "gitlab",
      },
    ];
    const path = materializeOpenCodeHooks(hooks, OUT);
    expect(existsSync(path)).toBe(true);
    const body = readFileSync(path, "utf8");
    expect(body).toContain("tool.execute.before");
    expect(body).toContain("echo pre-tool");
    expect(body).toContain("gitlab");
  });

  test("maps session.start to event handler", () => {
    const path = materializeOpenCodeHooks(
      [{ id: "session.start", command: "echo start", layer: "base" }],
      OUT,
    );
    const body = readFileSync(path, "utf8");
    expect(body).toContain("event");
    expect(body).toContain("session.created");
  });

  test("empty hooks still writes stub plugin", () => {
    const path = materializeOpenCodeHooks([], OUT);
    expect(existsSync(path)).toBe(true);
    expect(readFileSync(path, "utf8")).toContain("export");
  });
});

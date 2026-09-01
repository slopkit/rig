import { describe, expect, test } from "bun:test";
import { join } from "node:path";

const CLI = join(import.meta.dir, "../../src/index.ts");

describe("sessions create", () => {
  test("rejects unknown agent before starting the runtime", () => {
    const result = Bun.spawnSync(
      ["bun", "run", CLI, "sessions", "create", "--agent", "nope"],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(result.exitCode).toBe(1);
    const err = result.stderr.toString();
    expect(err).toContain("unknown agent 'nope'");
    expect(err).toContain("unslop-sample");
    expect(err).not.toContain("starting runtime");
  });
});

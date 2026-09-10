import { describe, expect, test } from "bun:test";
import { join } from "node:path";

const CLI = join(import.meta.dir, "../../src/index.ts");

function runRig(...argv: string[]): { exitCode: number; stderr: string } {
  const result = Bun.spawnSync(["bun", "run", CLI, ...argv], {
    stdout: "pipe",
    stderr: "pipe",
  });
  return {
    exitCode: result.exitCode ?? 1,
    stderr: result.stderr.toString(),
  };
}

const UNKNOWN_FLAG_CASES = [
  ["attach", "s1", "--dry-run"],
  ["shell", "s1", "--dry-run"],
  ["build", "deepwriter", "--dry-run"],
  ["session", "list", "--dry-run"],
  ["runtime", "status", "--dry-run"],
  ["agent", "list", "--dry-run"],
  ["supervisor", "list", "--dry-run"],
  ["nuke", "--confirm", "--dry-run"],
  ["card", "serve", "--dry-run"],
  ["inspect", "base", "--dry-run"],
  ["version", "--dry-run"],
  ["pull", "base@latest", "--dry-run"],
];

describe("CLI parseArgs", () => {
  for (const argv of UNKNOWN_FLAG_CASES) {
    test(`rig ${argv.join(" ")} rejects unknown flags`, () => {
      const result = runRig(...argv);
      expect(result.exitCode).toBe(1);
      expect(result.stderr).toContain("Unknown option '--dry-run'");
      expect(result.stderr).not.toContain("hint: run in a TTY");
    });
  }

  test("attach rejects --script (that flag belongs to rig shell)", () => {
    const result = runRig("attach", "s1", "--script", "echo hi");
    expect(result.exitCode).toBe(1);
    expect(result.stderr).toContain("Unknown option '--script'");
  });
});

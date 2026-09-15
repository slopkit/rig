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
  ["runtime", "list", "--dry-run"],
  ["nuke", "--confirm", "--dry-run"],
  ["card", "serve", "--dry-run"],
  ["inspect", "base", "--dry-run"],
  ["version", "--dry-run"],
  ["update", "--dry-run"],
  ["workspace", "init", "--dry-run"],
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

  test("rejects the retired supervisor command and flag", () => {
    const cmd = runRig("supervisor", "list");
    expect(cmd.exitCode).toBe(1);
    expect(cmd.stderr).toContain("unknown command: supervisor");
    const flag = runRig("session", "list", "--supervisor", "https://example");
    expect(flag.exitCode).toBe(1);
    expect(flag.stderr).toContain("Unknown option '--supervisor'");
  });
});

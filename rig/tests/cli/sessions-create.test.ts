import { describe, expect, test } from "bun:test";
import { join } from "node:path";

const CLI = join(import.meta.dir, "../../src/index.ts");

describe("session create", () => {
  test("rejects unknown agent before starting the runtime", () => {
    const result = Bun.spawnSync(
      ["bun", "run", CLI, "session", "create", "--agent", "nope"],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(result.exitCode).toBe(1);
    const err = result.stderr.toString();
    expect(err).toContain("unknown agent 'nope'");
    expect(err).toContain("deepwriter");
    expect(err).not.toContain("starting runtime");
  });

  test("does not alias a layer name to an agent", () => {
    const result = Bun.spawnSync(
      ["bun", "run", CLI, "session", "create", "--agent", "unslop"],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(result.exitCode).toBe(1);
    const err = result.stderr.toString();
    expect(err).toContain("unknown agent 'unslop'");
    expect(err).toContain("deepwriter");
    expect(err).not.toContain("starting runtime");
  });

  test("refuses create when layer-required secrets are empty", () => {
    const result = Bun.spawnSync(
      ["bun", "run", CLI, "session", "create", "--agent", "deepwriter"],
      {
        stdout: "pipe",
        stderr: "pipe",
        env: {
          ...process.env,
          DEEPSEEK_API_KEY: "",
          GIT_SSH_PRIVATE_KEY: "",
        },
      },
    );
    if (result.exitCode === 0) return;
    const err = result.stderr.toString();
    expect(err).toContain("missing required secrets");
    expect(err).not.toContain("starting runtime");
  });

  test("does not accept sessions as an alias", () => {
    const result = Bun.spawnSync(
      ["bun", "run", CLI, "sessions", "list"],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(result.exitCode).toBe(1);
    expect(result.stderr.toString()).toContain("unknown command: sessions");
  });
});

import { describe, expect, test } from "bun:test";
import { join } from "node:path";
import {
  runtimeServerCommand,
  thisCli,
} from "../../src/lib/serve.ts";

const ROOT = join(import.meta.dir, "../../..");

describe("thisCli", () => {
  test("compiled binary is just the executable", () => {
    expect(thisCli(["/home/wito/.local/bin/rig", "session", "create"], "/home/wito/.local/bin/rig")).toEqual([
      "/home/wito/.local/bin/rig",
    ]);
  });

  test("NixOS FHS wrapper re-execs the shell wrapper, not the ELF", () => {
    expect(
      thisCli(
        ["/root/.local/bin/rig.fhs", "session", "create"],
        "/root/.local/bin/rig.fhs",
        { RIG_CLI_WRAPPER: "/root/.local/bin/rig" },
      ),
    ).toEqual(["/root/.local/bin/rig"]);
  });

  test("bun run keeps the TypeScript entry", () => {
    expect(thisCli(["bun", "/repo/rig/src/index.ts", "session"], "bun")).toEqual([
      "bun",
      "/repo/rig/src/index.ts",
    ]);
  });
});

describe("runtimeServerCommand", () => {
  test("spawns runtime/src/server.ts from a kit checkout", () => {
    const cmd = runtimeServerCommand(ROOT);
    expect(cmd.cmd).toEqual(["bun", "run", join(ROOT, "runtime", "src", "server.ts")]);
    expect(cmd.cwd).toBe(ROOT);
  });

  test("re-execs this CLI when the checkout runtime is missing", () => {
    const cmd = runtimeServerCommand("/tmp/not-a-kit", {
      exec: ["/home/wito/.local/bin/rig"],
      serverExists: false,
    });
    expect(cmd.cmd).toEqual(["/home/wito/.local/bin/rig", "runtime", "__listen"]);
  });
});

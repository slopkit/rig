import { describe, expect, spyOn, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  readServicesJson,
  startSessionServices,
  stopSessionServices,
  waitTcpReady,
} from "../src/session-services.ts";
import type { SessionRecord } from "../src/backends/types.ts";

function makeSession(root: string): SessionRecord {
  const homeDir = join(root, "home");
  mkdirSync(homeDir, { recursive: true });
  return {
    id: "sess-1",
    agent: "test",
    backend: "nix",
    status: "running",
    createdAt: new Date().toISOString(),
    fs: {
      homeDir,
      workdirHostPath: join(root, "work"),
      rootStorePath: join(root, "root"),
    },
  };
}

describe("session-services", () => {
  test("readServicesJson returns null when missing", () => {
    const dir = mkdtempSync(join(tmpdir(), "svc-"));
    try {
      expect(readServicesJson(dir)).toBeNull();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("waitTcpReady resolves when port accepts", async () => {
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await waitTcpReady(`127.0.0.1:${server.port}`, 2000);
    } finally {
      server.stop(true);
    }
  });

  test("waitTcpReady bounds stalled connection attempts", async () => {
    const startedAt = Date.now();
    await expect(
      waitTcpReady("192.0.2.1:9", 50),
    ).rejects.toThrow("service ready timeout");
    expect(Date.now() - startedAt).toBeLessThan(500);
  });

  test("startSessionServices spawns command and waits for ready", async () => {
    const root = mkdtempSync(join(tmpdir(), "svc-sess-"));
    const session = makeSession(root);
    const previousBwrap = process.env.KIT_BWRAP;
    writeFileSync(
      join(session.fs!.homeDir, "services.json"),
      JSON.stringify({
        services: {
          flue: {
            command: ["/bin/flue-agent-server"],
            ready: { tcp: "127.0.0.1:3599", timeoutMs: 100 },
            work: { kind: "http", url: "http://127.0.0.1:3599/v1/prompt" },
          },
        },
      }),
    );
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 7,
          exited: new Promise<number>(() => {}),
          unref: () => {},
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 3599,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await startSessionServices(session);
      expect(spawn).toHaveBeenCalled();
      const argv = spawn.mock.calls[0]![0] as string[];
      expect(argv.at(-1)).toBe("/bin/flue-agent-server");
    } finally {
      server.stop(true);
      await stopSessionServices(session);
      spawn.mockRestore();
      kill.mockRestore();
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      rmSync(root, { recursive: true, force: true });
    }
  });
});

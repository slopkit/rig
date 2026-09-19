import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRuntimeApp } from "../src/app.ts";
import { createPersistedSessionStore, SessionStore } from "../src/sessions.ts";
import { upsertSessionRow } from "../src/session-db.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("persisted sessions over HTTP", () => {
  let dataDir: string;
  beforeEach(() => {
    dataDir = mkdtempSync(join(tmpdir(), "rig-recover-http-"));
  });
  afterEach(() => {
    rmSync(dataDir, { recursive: true, force: true });
  });

  test("GET /v1/sessions lists a row loaded from sqlite", async () => {
    upsertSessionRow(
      {
        record: {
          id: "s1",
          name: "keep-me",
          agent: "devops",
          backend: "nix",
          status: "stopped",
          createdAt: "2026-09-19T00:00:00.000Z",
        },
        turnState: "idle",
      },
      dataDir,
    );
    const store = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const app = createRuntimeApp({ token: "t", store });
    const res = await app.handle(
      new Request("http://localhost/v1/sessions", {
        headers: { authorization: "Bearer t" },
      }),
    );
    expect(res.status).toBe(200);
    const body = (await res.json()) as { sessions: { name?: string }[] };
    expect(body.sessions.some((s) => s.name === "keep-me")).toBe(true);
  });

  test("GET /healthz is ok while recover is in flight", async () => {
    const store = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const app = createRuntimeApp({ token: "t", store });
    void store.recover();
    const res = await app.handle(new Request("http://localhost/healthz"));
    expect(res.status).toBe(200);
    const body = (await res.json()) as { ok: boolean; service: string };
    expect(body.ok).toBe(true);
    expect(body.service).toBeTruthy();
  });

  test("createPersistedSessionStore opens sqlite and loads rows", () => {
    upsertSessionRow(
      {
        record: {
          id: "s2",
          name: "keep-me",
          agent: "devops",
          backend: "nix",
          status: "stopped",
          createdAt: "2026-09-19T00:00:00.000Z",
        },
        turnState: "idle",
      },
      dataDir,
    );
    const store = createPersistedSessionStore(dataDir);
    expect(store.list().some((s) => s.name === "keep-me")).toBe(true);
  });
});

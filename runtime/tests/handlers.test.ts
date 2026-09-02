import { describe, expect, test } from "bun:test";
import { SessionStore } from "../src/sessions.ts";
import { createAcpBridge } from "../src/acp.ts";
import {
  createSession,
  getAttachInfo,
  getSessionByName,
  listSessions,
  postAcp,
  resumeSession,
  suspendSession,
} from "../src/handlers/sessions.ts";
import { authorizeAttachUpgrade } from "../src/handlers/attach-ws.ts";
import { healthz } from "../src/handlers/health.ts";
import { RUNTIME_VERSION } from "../src/version.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("handlers/sessions", () => {
  test("createSession + list + suspend/resume", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const set = { status: 200 };
    const created = await createSession(
      store,
      { name: "h1", agent: "devops", backend: "nix" },
      set,
    );
    expect(set.status).toBe(201);
    expect((created as { name: string }).name).toBe("h1");
    expect((created as { status: string }).status).toBe("creating");
    await store.whenSettled((created as { id: string }).id);

    const listed = listSessions(store);
    expect(listed.sessions).toHaveLength(1);

    const byName = getSessionByName(store, "h1", { status: 200 });
    expect((byName as { id: string }).id).toBe((created as { id: string }).id);

    const suspended = await suspendSession(store, "h1", { status: 200 });
    expect((suspended as { status: string }).status).toBe("idle");
    const resumed = await resumeSession(store, "h1", { status: 200 });
    expect((resumed as { status: string }).status).toBe("running");
  });

  test("createSession requires agent", async () => {
    const set = { status: 200 };
    const res = await createSession(new SessionStore(), {}, set);
    expect(set.status).toBe(400);
    expect(res).toEqual({ error: "agent is required" });
  });

  test("getAttachInfo resolves by name; live from status", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const created = (await createSession(
      store,
      { name: "attach-me", agent: "devops", backend: "nix" },
      { status: 200 },
    )) as { id: string };
    await store.whenSettled(created.id);
    const info = getAttachInfo(store, "attach-me", "https://runtime.test", {
      status: 200,
    }) as { live: boolean; sessionId: string; status: string };
    expect(info.live).toBe(true);
    expect(info.sessionId).toBe(created.id);
  });

  test("authorizeAttachUpgrade refuses suspended sessions", async () => {
    const store = new SessionStore();
    const created = (await createSession(
      store,
      { name: "fc-suspend", agent: "devops", backend: "firecracker" },
      { status: 200 },
    )) as { id: string };
    await store.whenSettled(created.id);
    await suspendSession(store, created.id, { status: 200 });
    const set = { status: 200 };
    const req = new Request(
      `https://runtime.test/v1/sessions/${created.id}/attach/ws?access_token=tok`,
    );
    const denied = authorizeAttachUpgrade(req, created.id, "tok", store, set);
    expect(set.status).toBe(409);
    expect(denied).toEqual({ error: "cannot attach while session is suspended" });
  });

  test("authorizeAttachUpgrade resolves session by name", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const created = await createSession(
      store,
      { name: "by-name", agent: "devops", backend: "nix" },
      { status: 200 },
    ) as { id: string };
    await store.whenSettled(created.id);
    const set = { status: 200 };
    const req = new Request(
      "https://runtime.test/v1/sessions/by-name/attach/ws?access_token=tok",
    );
    const ok = authorizeAttachUpgrade(req, "by-name", "tok", store, set);
    expect(ok).toBeUndefined();
    expect(set.status).toBe(200);
  });

  test("postAcp initialize", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const acp = createAcpBridge();
    const set = { status: 200 };
    const session = (await createSession(
      store,
      { agent: "devops", backend: "nix" },
      set,
    )) as { id: string };
    await store.whenSettled(session.id);
    const res = await postAcp(
      store,
      acp,
      session.id,
      { jsonrpc: "2.0", id: 1, method: "initialize", params: {} },
      { status: 200 },
    );
    expect((res as { result: { protocolVersion: number } }).result.protocolVersion).toBe(1);
  });
});

describe("handlers/health", () => {
  test("healthz payload", () => {
    expect(healthz()).toEqual({
      ok: true,
      service: "rig-runtime",
      version: RUNTIME_VERSION,
    });
  });
});

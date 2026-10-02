import { describe, expect, test } from "bun:test";
import { SessionStore } from "../src/sessions.ts";
import { createAcpBridge } from "../src/acp.ts";
import {
  createSession,
  getAttachInfo,
  getSessionByName,
  getShellInfo,
  listSessions,
  postAcp,
  resumeSession,
  stopSession,
  suspendSession,
} from "../src/handlers/sessions.ts";
import type { RunHarnessFn } from "../src/acp.ts";
import type { Backend, SessionRecord, SessionSpec } from "../src/backends/types.ts";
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

  test("createSession rejects a non-string env value with a specific error", async () => {
    const set = { status: 200 };
    const res = await createSession(
      new SessionStore(),
      { agent: "devops", env: { N: 1 } },
      set,
    );
    expect(set.status).toBe(400);
    expect(res).toEqual({ error: "invalid env" });
  });

  test("getAttachInfo resolves by name; live from status", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const created = (await createSession(
      store,
      { name: "attach-me", agent: "devops", backend: "nix" },
      { status: 200 },
    )) as { id: string };
    await store.whenSettled(created.id);
    const info = (await getAttachInfo(store, "attach-me", "https://runtime.test", {
      status: 200,
    })) as { live: boolean; sessionId: string; status: string };
    expect(info.live).toBe(true);
    expect(info.sessionId).toBe(created.id);
    expect(
      ((await getAttachInfo(store, "attach-me", "https://runtime.test", {
        status: 200,
      })) as { websocketPath: string }).websocketPath,
    ).toBe(`/v1/sessions/${created.id}/attach/ws`);
    expect(
      ((await getShellInfo(store, "attach-me", "https://runtime.test", {
        status: 200,
      })) as { websocketPath: string }).websocketPath,
    ).toBe(`/v1/sessions/${created.id}/shell/ws`);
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
    const denied = await authorizeAttachUpgrade(req, created.id, "tok", store, set);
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
    const ok = await authorizeAttachUpgrade(req, "by-name", "tok", store, set);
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

  test("postAcp prompt waits until the session is running", async () => {
    let release!: () => void;
    const hold = new Promise<void>((resolve) => {
      release = resolve;
    });
    const delayed: Backend = {
      id: "nix",
      async create(spec: SessionSpec): Promise<SessionRecord> {
        await hold;
        return {
          ...spec,
          status: "running",
          createdAt: new Date().toISOString(),
          attachUrl: `/v1/sessions/${spec.id}/attach`,
          acpUrl: `/v1/sessions/${spec.id}/acp`,
        };
      },
      async stop(session) {
        return { ...session, status: "stopped" };
      },
    };
    const store = new SessionStore({ nix: delayed });
    const stub: RunHarnessFn = async (_session, work) => ({
      code: 0,
      stopReason: "end_turn",
      output: `flue ran: ${work?.prompt ?? ""}`,
    });
    const created = (await createSession(
      store,
      { name: "wait-acp", agent: "devops", backend: "nix" },
      { status: 200 },
    )) as { id: string; status: string };
    expect(created.status).toBe("creating");
    const pending = postAcp(
      store,
      createAcpBridge(),
      created.id,
      { jsonrpc: "2.0", id: 1, method: "session/prompt", params: { prompt: "hello" } },
      { status: 200 },
      stub,
    );
    await Bun.sleep(40);
    expect(store.get(created.id)?.status).toBe("creating");
    release();
    const res = await pending;
    expect((res as { result: { stopReason: string } }).result.stopReason).toBe("end_turn");
    expect(JSON.stringify(res)).toContain("flue ran: hello");
  });

  test("postAcp prompt returns 409 when the session is stopped", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const created = (await createSession(
      store,
      { name: "stopped-acp", agent: "devops", backend: "nix" },
      { status: 200 },
    )) as { id: string };
    await store.whenSettled(created.id);
    await stopSession(store, created.id, { status: 200 });
    const set = { status: 200 };
    const res = await postAcp(
      store,
      createAcpBridge(),
      created.id,
      { jsonrpc: "2.0", id: 1, method: "session/prompt", params: { prompt: "hello" } },
      set,
    );
    expect(set.status).toBe(409);
    expect(res).toEqual({ error: "cannot use ACP while session is stopped" });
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

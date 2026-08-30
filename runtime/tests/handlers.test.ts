import { describe, expect, test } from "bun:test";
import { SessionStore } from "../src/sessions.ts";
import { createAcpBridge } from "../src/acp.ts";
import {
  createSession,
  getSessionByName,
  listSessions,
  postAcp,
  resumeSession,
  suspendSession,
} from "../src/handlers/sessions.ts";
import { healthz } from "../src/handlers/health.ts";

describe("handlers/sessions", () => {
  test("createSession + list + suspend/resume", async () => {
    const store = new SessionStore();
    const set = { status: 200 };
    const created = await createSession(
      store,
      { name: "h1", agent: "devops", backend: "nix" },
      set,
    );
    expect(set.status).toBe(201);
    expect((created as { name: string }).name).toBe("h1");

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

  test("postAcp initialize", async () => {
    const store = new SessionStore();
    const acp = createAcpBridge();
    const set = { status: 200 };
    const session = (await createSession(
      store,
      { agent: "devops", backend: "nix" },
      set,
    )) as { id: string };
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
    expect(healthz()).toEqual({ ok: true, service: "kit-runtime" });
  });
});

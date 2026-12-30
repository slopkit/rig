import { describe, expect, test } from "bun:test";
import {
  RuntimeClient,
  RuntimeHttpError,
} from "../src/index.ts";

type Recorded = {
  url: string;
  method: string;
  auth: string | null;
  body: unknown;
};

function mockFetch(
  handler: (req: Recorded) => { status: number; body?: unknown },
): { fetch: typeof fetch; calls: Recorded[] } {
  const calls: Recorded[] = [];
  const fetchFn = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const headers = new Headers(init?.headers);
    const recorded: Recorded = {
      url: String(input),
      method: (init?.method ?? "GET").toUpperCase(),
      auth: headers.get("authorization"),
      body: typeof init?.body === "string" ? JSON.parse(init.body) : init?.body,
    };
    calls.push(recorded);
    const result = handler(recorded);
    return new Response(
      result.body === undefined ? null : JSON.stringify(result.body),
      {
        status: result.status,
        headers: { "content-type": "application/json" },
      },
    );
  }) as typeof fetch;
  return { fetch: fetchFn, calls };
}

function client(fetchFn: typeof fetch): RuntimeClient {
  return new RuntimeClient({
    baseUrl: "https://runtime.example/",
    token: "secret",
    fetch: fetchFn,
  });
}

describe("RuntimeClient.fromEnv", () => {
  test("requires RIG_RUNTIME_URL and RIG_RUNTIME_TOKEN", () => {
    expect(() => RuntimeClient.fromEnv({})).toThrow(
      "RIG_RUNTIME_URL and RIG_RUNTIME_TOKEN are required",
    );
  });
});

describe("RuntimeClient", () => {
  test("getByName returns a session and sends a bearer token", async () => {
    const { fetch: fetchFn, calls } = mockFetch(() => ({
      status: 200,
      body: { id: "s1", name: "agency-1-2-developer", agent: "agency-developer", status: "running" },
    }));
    const session = await client(fetchFn).getByName("agency-1-2-developer");
    expect(session).toEqual({
      id: "s1",
      name: "agency-1-2-developer",
      agent: "agency-developer",
      status: "running",
    });
    expect(calls[0]).toMatchObject({
      url: "https://runtime.example/v1/sessions/by-name/agency-1-2-developer",
      method: "GET",
      auth: "Bearer secret",
    });
  });

  test("getByName returns null on 404", async () => {
    const { fetch: fetchFn } = mockFetch(() => ({ status: 404, body: { error: "not found" } }));
    expect(await client(fetchFn).getByName("missing")).toBeNull();
  });

  test("getByName throws RuntimeHttpError on other failures", async () => {
    const { fetch: fetchFn } = mockFetch(() => ({ status: 503, body: "down" }));
    try {
      await client(fetchFn).getByName("x");
      throw new Error("expected throw");
    } catch (e) {
      expect(e).toBeInstanceOf(RuntimeHttpError);
      expect((e as RuntimeHttpError).status).toBe(503);
    }
  });

  test("list returns sessions from the collection payload", async () => {
    const { fetch: fetchFn } = mockFetch(() => ({
      status: 200,
      body: { sessions: [{ id: "a", agent: "x", status: "running" }] },
    }));
    const sessions = await client(fetchFn).list();
    expect(sessions).toEqual([{ id: "a", agent: "x", status: "running" }]);
  });

  test("create posts the session body", async () => {
    const { fetch: fetchFn, calls } = mockFetch(() => ({
      status: 201,
      body: { id: "new", name: "n1", agent: "agency-developer", status: "creating" },
    }));
    const created = await client(fetchFn).create({
      name: "n1",
      agent: "agency-developer",
      backend: "nix",
      work: { prompt: "hi", context: { role: "developer" } },
      workdir: { kind: "clone", url: "https://example.com/repo.git", ref: "main" },
      env: { KIT_TOKEN_OPERATOR: "glpat-x", KIT_SESSION_NAME: "agency-operator-c1" },
    });
    expect(created.id).toBe("new");
    expect(calls[0]).toMatchObject({
      url: "https://runtime.example/v1/sessions",
      method: "POST",
      body: {
        name: "n1",
        agent: "agency-developer",
        backend: "nix",
        work: { prompt: "hi", context: { role: "developer" } },
        workdir: { kind: "clone", url: "https://example.com/repo.git", ref: "main" },
        env: { KIT_TOKEN_OPERATOR: "glpat-x", KIT_SESSION_NAME: "agency-operator-c1" },
      },
    });
  });

  test("prompt posts session/prompt JSON-RPC to the session ACP path", async () => {
    const { fetch: fetchFn, calls } = mockFetch(() => ({
      status: 200,
      body: {
        jsonrpc: "2.0",
        id: 1,
        result: {
          stopReason: "end_turn",
          updates: [
            { sessionUpdate: "user_message_chunk", content: { type: "text", text: "do the work" } },
            { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "flue ran: do the work" } },
          ],
        },
      },
    }));
    const answer = await client(fetchFn).prompt(
      { id: "abc", agent: "x", status: "running" },
      "do the work",
    );
    expect(answer).toEqual({
      stopReason: "end_turn",
      text: "flue ran: do the work",
    });
    expect(calls[0]).toMatchObject({
      url: "https://runtime.example/v1/sessions/abc/acp",
      method: "POST",
      body: {
        jsonrpc: "2.0",
        id: 1,
        method: "session/prompt",
        params: { prompt: "do the work" },
      },
    });
  });

  test("resume posts to the resume path and returns the woken session", async () => {
    const { fetch: fetchFn, calls } = mockFetch(() => ({
      status: 200,
      body: { id: "s1", name: "agency-operator-c1", agent: "agency-operator", status: "idle" },
    }));
    const resumed = await client(fetchFn).resume("s1");
    expect(resumed).toEqual({
      id: "s1",
      name: "agency-operator-c1",
      agent: "agency-operator",
      status: "idle",
    });
    expect(calls[0]).toMatchObject({
      url: "https://runtime.example/v1/sessions/s1/resume",
      method: "POST",
    });
  });

  test("resume throws RuntimeHttpError on failure", async () => {
    const { fetch: fetchFn } = mockFetch(() => ({ status: 409, body: "nope" }));
    try {
      await client(fetchFn).resume("s1");
      throw new Error("expected throw");
    } catch (e) {
      expect(e).toBeInstanceOf(RuntimeHttpError);
      expect((e as RuntimeHttpError).status).toBe(409);
    }
  });

  test("delete ignores 404", async () => {
    const { fetch: fetchFn, calls } = mockFetch(() => ({ status: 404 }));
    await client(fetchFn).delete("gone");
    expect(calls[0]).toMatchObject({
      url: "https://runtime.example/v1/sessions/gone",
      method: "DELETE",
    });
  });

  test("delete throws RuntimeHttpError on other failures", async () => {
    const { fetch: fetchFn } = mockFetch(() => ({ status: 500, body: "nope" }));
    try {
      await client(fetchFn).delete("abc");
      throw new Error("expected throw");
    } catch (e) {
      expect(e).toBeInstanceOf(RuntimeHttpError);
      expect((e as RuntimeHttpError).status).toBe(500);
    }
  });

  test("get and transcript return null for a session that is not there", async () => {
    const kept = { sessionId: "s1", status: "stopped", deletedAt: "2026-12-30", updates: [] };
    const { fetch: fetchFn, calls } = mockFetch(({ url }) =>
      url.endsWith("/gone") ? { status: 404 } : { status: 200, body: kept },
    );
    const rig = client(fetchFn);
    expect(await rig.transcript("s1")).toMatchObject(kept);
    expect(await rig.transcript("gone")).toBeNull();
    expect(await rig.get("a/b")).not.toBeNull();
    expect(await rig.get("gone")).toBeNull();
    expect(calls.map((call) => call.url)).toEqual([
      "https://runtime.example/v1/transcripts/s1",
      "https://runtime.example/v1/transcripts/gone",
      "https://runtime.example/v1/sessions/a%2Fb",
      "https://runtime.example/v1/sessions/gone",
    ]);
  });

  test("mintSessionToken posts scopes and parses the scoped token", async () => {
    const { fetch: fetchFn, calls } = mockFetch(() => ({
      status: 201,
      body: {
        token: "opaque-token",
        sessionId: "s1",
        scopes: ["acp"],
        expiresAt: 42,
      },
    }));
    const minted = await client(fetchFn).mintSessionToken("s1", {
      scopes: ["acp"],
      ttlMs: 60_000,
    });
    expect(minted).toEqual({
      token: "opaque-token",
      sessionId: "s1",
      scopes: ["acp"],
      expiresAt: 42,
    });
    expect(calls[0]).toMatchObject({
      url: "https://runtime.example/v1/sessions/s1/token",
      method: "POST",
      auth: "Bearer secret",
      body: { scopes: ["acp"], ttlMs: 60_000 },
    });
  });

  test("createLoginTicket returns the one-time token and throws on failure", async () => {
    const { fetch: fetchFn, calls } = mockFetch(() => ({
      status: 201,
      body: { token: "ticket-one" },
    }));
    expect(await client(fetchFn).createLoginTicket()).toBe("ticket-one");
    expect(calls[0]).toMatchObject({
      url: "https://runtime.example/v1/login-tickets",
      method: "POST",
    });

    const { fetch: failing } = mockFetch(() => ({ status: 404 }));
    await expect(client(failing).createLoginTicket()).rejects.toBeInstanceOf(
      RuntimeHttpError,
    );
  });
});

import { describe, expect, test } from "bun:test";
import {
  authorizeLogsUpgrade,
  logsBacklogPayload,
  onLogsOpen,
  type LogsWs,
} from "../src/handlers/logs-ws.ts";
import { createSessionLogStore } from "../src/session-logs.ts";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";
import { tokenCookieHeader } from "../src/web/token-cookie.ts";

describe("session logs websocket", () => {
  test("authorizeLogsUpgrade accepts cookie token", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "alpha", agent: "deepwriter" });
    const set = { status: 200 };
    const result = authorizeLogsUpgrade(
      new Request("http://runtime.test/v1/sessions/alpha/logs/ws", {
        headers: { cookie: tokenCookieHeader("secret") },
      }),
      "alpha",
      "secret",
      store,
      set,
    );
    expect(result).toBeUndefined();
    expect(set.status).toBe(200);
  });

  test("authorizeLogsUpgrade rejects missing auth", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "alpha", agent: "deepwriter" });
    const set = { status: 200 };
    const result = authorizeLogsUpgrade(
      new Request("http://runtime.test/v1/sessions/alpha/logs/ws"),
      "alpha",
      "secret",
      store,
      set,
    );
    expect(result).toEqual({ error: "unauthorized" });
    expect(set.status).toBe(401);
  });

  test("onLogsOpen sends backlog then live frames", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const session = await store.create({ name: "alpha", agent: "deepwriter" });
    const logs = createSessionLogStore();
    logs.append(session.id, { stream: "session", text: "old" });
    const sent: string[] = [];
    const ws: LogsWs = {
      send: (data) => {
        sent.push(typeof data === "string" ? data : String(data));
      },
      close: () => {},
      data: { params: { id: "alpha" } },
    };
    const unsub = onLogsOpen(ws, store, logs);
    logs.append(session.id, {
      stream: "process",
      channel: "stderr",
      text: "live-err",
    });
    unsub();
    expect(sent[0]).toContain('"type":"backlog"');
    expect(sent[0]).toContain("old");
    expect(sent.some((s) => s.includes("live-err"))).toBe(true);
  });

  test("logsBacklogPayload groups frames", () => {
    const logs = createSessionLogStore();
    logs.append("s1", { stream: "session", text: "a" });
    logs.append("s1", { stream: "process", channel: "stdout", text: "b" });
    const payload = logsBacklogPayload(logs, "s1");
    expect(payload.type).toBe("backlog");
    expect(payload.frames).toHaveLength(2);
  });
});

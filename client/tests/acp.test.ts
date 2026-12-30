import { afterEach, describe, expect, test } from "bun:test";
import { AcpError, RuntimeClient, acpUrl, openAcp, type AcpMessage } from "../src/index.ts";

type Socket = { send(text: string): void; close(): void };
type Handler = (message: AcpMessage, socket: Socket) => void;

let stop = () => {};
afterEach(() => stop());

/** A runtime's `/v1/acp` that hands each message to `handler`. */
function runtime(handler: Handler) {
  const heard: AcpMessage[] = [];
  const server = Bun.serve({
    port: 0,
    fetch(request, server) {
      if (new URL(request.url).pathname !== "/v1/acp") return new Response("", { status: 404 });
      const protocol = request.headers.get("sec-websocket-protocol");
      const headers = protocol ? { "sec-websocket-protocol": protocol } : undefined;
      return server.upgrade(request, { headers }) ? undefined : new Response("", { status: 400 });
    },
    websocket: {
      message(socket, text) {
        const message = JSON.parse(String(text)) as AcpMessage;
        heard.push(message);
        handler(message, socket);
      },
    },
  });
  stop = () => server.stop(true);
  return { url: `http://127.0.0.1:${server.port}`, heard };
}

const reply = (socket: Socket, message: object) =>
  socket.send(JSON.stringify({ jsonrpc: "2.0", ...message }));
const client = { name: "test", version: "0" };

describe("acp", () => {
  test("the address of a runtime", () => {
    expect(acpUrl("https://rig.test/")).toBe("wss://rig.test/v1/acp");
    expect(acpUrl("http://127.0.0.1:7443")).toBe("ws://127.0.0.1:7443/v1/acp");
  });

  test("follows a session, answers the runtime and runs a turn", async () => {
    const { url, heard } = runtime((message, socket) => {
      if (message.method === "session/load") {
        reply(socket, { method: "session/update", params: { update: { n: 1 } } });
      }
      if (message.method === "session/prompt") {
        reply(socket, { id: "r1", method: "session/request_permission", params: {} });
        reply(socket, { id: "r2", method: "fs/read_text_file", params: {} });
        reply(socket, { method: "_rig/turn", params: { state: "ended" } });
      }
      const result =
        message.method === "session/prompt" ? { stopReason: "cancelled", _meta: { turnId: "t1" } } : {};
      if (message.method && message.id !== undefined) reply(socket, { id: message.id, result });
    });
    const told: unknown[] = [];
    // A token no subprotocol could hold.
    const acp = await new RuntimeClient({ baseUrl: url, token: "a/b=" }).acp({
      client,
      onNotification: (message) => told.push(message.params),
      onRequest: (message) =>
        message.method === "session/request_permission" ? { outcome: "yes" } : undefined,
    });
    expect(heard[0]).toMatchObject({
      method: "initialize",
      params: { protocolVersion: 1, clientInfo: client, _meta: { sessionToken: "a/b=" } },
    });
    await acp.load("s1", { after: 4, resume: false });
    expect(heard[1].params).toMatchObject({
      sessionId: "s1",
      _meta: { rig: { after: 4, resume: false } },
    });
    expect(await acp.prompt("s1", "go")).toEqual({ stopReason: "cancelled", turnId: "t1" });
    expect(told).toEqual([{ update: { n: 1 } }, { state: "ended" }]);
    acp.cancel("s1");
    await acp.call("session/list");
    expect(heard.filter((message) => !message.method)).toMatchObject([
      { id: "r1", result: { outcome: "yes" } },
      { id: "r2", error: { code: -32601 } },
    ]);
    expect(heard.at(-2)).toMatchObject({ method: "session/cancel", params: { sessionId: "s1" } });
    expect(heard.at(-2)).not.toHaveProperty("id");
    acp.close();
    await expect(acp.call("session/list")).rejects.toThrow("closed");
  });

  test("a refused token, a refused request and a lost connection", async () => {
    let refuse = true;
    const { url } = runtime((message, socket) => {
      if (message.method === "session/list") return socket.close();
      const error = { code: -32602, message: "invalid or expired session token" };
      const refused = refuse || message.method === "session/new";
      reply(socket, { id: message.id, ...(refused ? { error } : { result: {} }) });
    });
    const options = { url: acpUrl(url), token: "old", client };
    const refused = await openAcp(options).catch((error) => error);
    expect(refused).toBeInstanceOf(AcpError);
    expect(refused).toMatchObject({ code: -32602, message: "invalid or expired session token" });

    refuse = false;
    let closed = 0;
    const acp = await openAcp({ ...options, onClose: () => closed++ });
    await expect(acp.call("session/new")).rejects.toBeInstanceOf(AcpError);
    expect(closed).toBe(0);
    await expect(acp.call("session/list")).rejects.toThrow("closed");
    expect(closed).toBe(1);
  });

  test("gives up on a runtime that is not there or says nothing", async () => {
    const { url } = runtime(() => {});
    await expect(openAcp({ url: acpUrl(url), client, timeoutMs: 50 })).rejects.toThrow("in time");
    await expect(openAcp({ url: "ws://127.0.0.1:1/v1/acp", client })).rejects.toThrow("connect");
  });
});

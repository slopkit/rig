import { describe, expect, test } from "bun:test";
import { createLoginTicketStore } from "../src/web/login-tickets.ts";
import { createRuntimeApp } from "../src/app.ts";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("login tickets", () => {
  test("issue then redeem once", () => {
    const tickets = createLoginTicketStore();
    const token = tickets.issue();
    expect(token).not.toBe("");
    expect(tickets.redeem(token)).toBe(true);
    expect(tickets.redeem(token)).toBe(false);
  });

  test("unknown ticket fails", () => {
    expect(createLoginTicketStore().redeem("nope")).toBe(false);
  });

  test("expired ticket fails", () => {
    let now = 1_000;
    const tickets = createLoginTicketStore({
      now: () => now,
      ttlMs: 10,
    });
    const token = tickets.issue();
    now = 1_011;
    expect(tickets.redeem(token)).toBe(false);
  });

  test("POST /v1/login-tickets issues a one-time ticket", async () => {
    const tickets = createLoginTicketStore();
    const app = createRuntimeApp({ token: "secret-token", loginTickets: tickets });
    const unauthorized = await app.handle(
      new Request("http://runtime.test/v1/login-tickets", { method: "POST" }),
    );
    expect(unauthorized.status).toBe(401);

    const res = await app.handle(
      new Request("http://runtime.test/v1/login-tickets", {
        method: "POST",
        headers: { authorization: "Bearer secret-token" },
      }),
    );
    expect(res.status).toBe(201);
    const body = (await res.json()) as { token?: string };
    expect(typeof body.token).toBe("string");
    expect(body.token).not.toBe("secret-token");
    expect(tickets.redeem(body.token!)).toBe(true);
  });

  test("GET /sessions/:name?login= redeems into the token cookie", async () => {
    const tickets = createLoginTicketStore();
    const login = tickets.issue();
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "deepwriter-alpha", agent: "deepwriter" });
    const app = createRuntimeApp({
      token: "secret-token",
      store,
      loginTickets: tickets,
    });
    const res = await app.handle(
      new Request(
        `http://runtime.test/sessions/deepwriter-alpha?login=${encodeURIComponent(login)}`,
      ),
    );
    expect(res.status).toBe(303);
    expect(res.headers.get("location")).toBe("/sessions/deepwriter-alpha");
    const cookie = res.headers.get("set-cookie") ?? "";
    expect(cookie).toContain("rig-runtime-token=secret-token");
    expect(cookie.toLowerCase()).toContain("httponly");

    const replay = await app.handle(
      new Request(
        `http://runtime.test/sessions/deepwriter-alpha?login=${encodeURIComponent(login)}`,
      ),
    );
    expect(replay.status).toBe(401);
    expect(replay.headers.get("set-cookie") ?? "").not.toContain("secret-token");
  });
});

import { describe, expect, test } from "bun:test";
import { RuntimeClient } from "../../src/lib/runtime-client.ts";

describe("RuntimeClient", () => {
  test("builds authorized requests against a mock fetch", async () => {
    const calls: { url: string; auth?: string | null }[] = [];
    const original = globalThis.fetch;
    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const headers = new Headers(init?.headers);
      calls.push({ url, auth: headers.get("authorization") });
      return new Response(
        JSON.stringify({
          id: "abc",
          agent: "devops",
          backend: "nix",
          status: "running",
          attachUrl: "/v1/sessions/abc/attach",
          acpUrl: "/v1/sessions/abc/acp",
        }),
        { status: 201, headers: { "content-type": "application/json" } },
      );
    }) as typeof fetch;

    try {
      const client = new RuntimeClient({
        baseUrl: "https://runtime.example",
        token: "secret",
        insecureTls: true,
      });
      const s = await client.createSession({ agent: "devops", name: "n1", work: { prompt: "hi" } });
      expect(s.id).toBe("abc");
      expect(calls[0].url).toBe("https://runtime.example/v1/sessions");
      expect(calls[0].auth).toBe("Bearer secret");
    } finally {
      globalThis.fetch = original;
    }
  });
});

import { describe, expect, test } from "bun:test";
import { bytesToUtf8 } from "../../src/lib/bytes.ts";

describe("bytesToUtf8", () => {
  test("decodes Elysia JSON.stringified Uint8Array frames", () => {
    const payload = new TextEncoder().encode("[rig-runtime] pty ready\r\n");
    expect(bytesToUtf8(JSON.stringify(payload))).toBe("[rig-runtime] pty ready\r\n");
  });
});

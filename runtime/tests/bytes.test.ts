import { describe, expect, test } from "bun:test";
import { bytesToUtf8 } from "../src/bytes.ts";

describe("bytesToUtf8", () => {
  test("decodes string, ArrayBuffer, and views", () => {
    expect(bytesToUtf8("hi")).toBe("hi");
    expect(bytesToUtf8(new TextEncoder().encode("ok"))).toBe("ok");
    expect(bytesToUtf8(new TextEncoder().encode("ab").buffer)).toBe("ab");
  });

  test("decodes Elysia JSON.stringified Uint8Array frames", () => {
    const payload = new TextEncoder().encode("[rig-runtime] pty ready\r\n");
    const wire = JSON.stringify(payload);
    expect(wire.startsWith('{"0":')).toBe(true);
    expect(bytesToUtf8(wire)).toBe("[rig-runtime] pty ready\r\n");
  });

  test("leaves ordinary JSON text alone", () => {
    expect(bytesToUtf8('{"type":"resize","cols":80}')).toBe(
      '{"type":"resize","cols":80}',
    );
  });
});

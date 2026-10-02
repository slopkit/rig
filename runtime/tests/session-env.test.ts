import { describe, expect, test } from "bun:test";
import { createSessionBodySchema } from "../src/schemas.ts";

describe("createSession env", () => {
  test("accepts a string env map", () => {
    const parsed = createSessionBodySchema.parse({
      agent: "coder",
      env: { ROAST_MCP_URL: "https://roast.test/mcp", ROAST_MCP_TOKEN: "tok" },
    });
    expect(parsed.env).toEqual({
      ROAST_MCP_URL: "https://roast.test/mcp",
      ROAST_MCP_TOKEN: "tok",
    });
  });

  test("rejects a non-string env value", () => {
    expect(() =>
      createSessionBodySchema.parse({ agent: "coder", env: { N: 1 } }),
    ).toThrow();
  });
});

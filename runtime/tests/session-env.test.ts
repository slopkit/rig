import { afterEach, beforeEach, describe, expect, spyOn, test } from "bun:test";
import { startNixRuntime } from "../src/backends/nix.ts";
import type { SessionRecord } from "../src/backends/types.ts";
import * as processes from "../src/session-processes.ts";
import * as services from "../src/session-services.ts";
import { createSessionBodySchema } from "../src/schemas.ts";
import { SessionStore } from "../src/sessions.ts";

describe("SessionStore beginCreate env", () => {
  test("a created session carries its env", () => {
    const store = new SessionStore(undefined, { persist: false });
    const record = store.beginCreate({
      agent: "coder",
      env: { ROAST_MCP_TOKEN: "tok" },
    });
    expect(store.get(record.id)?.env).toEqual({ ROAST_MCP_TOKEN: "tok" });
  });
});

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

describe("startNixRuntime env precedence", () => {
  let previousGitlabToken: string | undefined;

  beforeEach(() => {
    previousGitlabToken = process.env.GITLAB_TOKEN;
    process.env.GITLAB_TOKEN = "real-secret";
  });

  afterEach(() => {
    if (previousGitlabToken === undefined) delete process.env.GITLAB_TOKEN;
    else process.env.GITLAB_TOKEN = previousGitlabToken;
  });

  test("agent secrets win over a same-named session env key", async () => {
    let captured: Record<string, string> | undefined;
    const procSpy = spyOn(processes, "startSessionProcesses").mockImplementation(
      async (_session, opts) => {
        captured = opts?.env;
      },
    );
    const svcSpy = spyOn(services, "startSessionServices").mockImplementation(
      async () => {},
    );
    try {
      const session: SessionRecord = {
        id: "env-precedence",
        agent: "test-agent",
        backend: "nix",
        status: "running",
        createdAt: new Date().toISOString(),
        env: { GITLAB_TOKEN: "client-token", ROAST_MCP_TOKEN: "tok" },
      };
      await startNixRuntime(session);
    } finally {
      procSpy.mockRestore();
      svcSpy.mockRestore();
    }

    expect(captured?.GITLAB_TOKEN).toBe("real-secret");
    expect(captured?.ROAST_MCP_TOKEN).toBe("tok");
  });
});

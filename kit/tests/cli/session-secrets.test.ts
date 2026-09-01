import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  assertDeepseekKey,
  DEEPSEEK_GOVERNOR_HINT,
  loadAgentSecretsSync,
} from "../../src/lib/session-secrets.ts";

const FIXTURE = join(tmpdir(), `kit-session-secrets-${process.pid}`);

afterEach(() => {
  rmSync(FIXTURE, { recursive: true, force: true });
});

describe("session secrets", () => {
  test("assertDeepseekKey explains the governor 401", () => {
    expect(() =>
      assertDeepseekKey({ values: {}, missing: ["DEEPSEEK_API_KEY"] }),
    ).toThrow(DEEPSEEK_GOVERNOR_HINT);
  });

  test("loadAgentSecretsSync reads dotenv via secretspec", () => {
    mkdirSync(join(FIXTURE, "agents", "demo"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "agents", "demo", "secretspec.toml"),
      `
[project]
name = "demo"
revision = "1.0"

[providers]
dotenv = "dotenv://.env"

[profiles.development]
DEMO_TOKEN = { description = "demo", required = false, default = "" }

[scopes.demo]
secrets = ["DEMO_TOKEN"]
`,
    );
    writeFileSync(join(FIXTURE, ".env"), "DEMO_TOKEN=from-dotenv\n");
    const loaded = loadAgentSecretsSync(FIXTURE, "demo");
    expect(loaded.values.DEMO_TOKEN).toBe("from-dotenv");
    expect(loaded.missing).not.toContain("DEMO_TOKEN");
  });

  test("falls back to secretspec env provider", () => {
    mkdirSync(join(FIXTURE, "agents", "demo"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "agents", "demo", "secretspec.toml"),
      `
[project]
name = "demo"
revision = "1.0"
[profiles.development]
DEMO_TOKEN = { description = "demo", required = false, default = "" }
[scopes.demo]
secrets = ["DEMO_TOKEN"]
`,
    );
    const script = `
      import { loadAgentSecretsSync } from ${JSON.stringify(join(import.meta.dir, "../../src/lib/session-secrets.ts"))};
      const loaded = loadAgentSecretsSync(${JSON.stringify(FIXTURE)}, "demo");
      if (loaded.values.DEMO_TOKEN !== "from-os-env") process.exit(2);
    `;
    const result = Bun.spawnSync(["bun", "-e", script], {
      env: { ...process.env, DEMO_TOKEN: "from-os-env" },
    });
    expect(result.exitCode).toBe(0);
  });

  test("missing manifest yields empty secrets", () => {
    expect(loadAgentSecretsSync(FIXTURE, "nope")).toEqual({
      values: {},
      missing: [],
    });
  });
});

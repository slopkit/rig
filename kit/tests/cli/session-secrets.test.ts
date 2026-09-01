import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  assertRequiredSecrets,
  formatMissingRequired,
  loadAgentSecretsSync,
} from "../../src/lib/session-secrets.ts";

const FIXTURE = join(tmpdir(), `kit-session-secrets-${process.pid}`);

afterEach(() => {
  rmSync(FIXTURE, { recursive: true, force: true });
});

function writeDemoSpec(requiredDefault = false): void {
  mkdirSync(join(FIXTURE, "agents", "demo"), { recursive: true });
  writeFileSync(
    join(FIXTURE, "agents", "demo", "secretspec.toml"),
    `
[project]
name = "demo"
revision = "1.0"

[providers]
dotenv = "dotenv://.env"

[profiles.default]
DEMO_TOKEN = { description = "demo", required = ${requiredDefault} }
OPTIONAL_HOST = { description = "host", required = false, default = "example.com" }

[profiles.development]
DEMO_TOKEN = { description = "demo", required = false, default = "" }
OPTIONAL_HOST = { description = "host", required = false, default = "example.com" }

[scopes.demo]
secrets = ["DEMO_TOKEN", "OPTIONAL_HOST"]
`,
  );
}

describe("session secrets", () => {
  test("assertRequiredSecrets lists every missing required secret", () => {
    expect(() =>
      assertRequiredSecrets({
        values: {},
        missing: ["DEMO_TOKEN", "DEEPSEEK_API_KEY"],
        missingRequired: ["DEMO_TOKEN", "DEEPSEEK_API_KEY"],
      }),
    ).toThrow(/missing required secrets: DEMO_TOKEN, DEEPSEEK_API_KEY/);
    expect(formatMissingRequired(["DEEPSEEK_API_KEY"])).not.toContain(
      "governor",
    );
  });

  test("loadAgentSecretsSync reads dotenv via secretspec", () => {
    writeDemoSpec(true);
    writeFileSync(join(FIXTURE, ".env"), "DEMO_TOKEN=from-dotenv\n");
    const loaded = loadAgentSecretsSync(FIXTURE, "demo");
    expect(loaded.values.DEMO_TOKEN).toBe("from-dotenv");
    expect(loaded.missingRequired).toEqual([]);
  });

  test("required default-profile secrets stay missing without a value", () => {
    writeDemoSpec(true);
    const loaded = loadAgentSecretsSync(FIXTURE, "demo");
    expect(loaded.missingRequired).toContain("DEMO_TOKEN");
    expect(loaded.missingRequired).not.toContain("OPTIONAL_HOST");
    expect(loaded.values.OPTIONAL_HOST).toBe("example.com");
  });

  test("missing-required hint comes from the layer secretspec description", () => {
    mkdirSync(join(FIXTURE, "layers", "deepseek"), { recursive: true });
    mkdirSync(join(FIXTURE, "agents", "demo"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "layers", "deepseek", "secretspec.toml"),
      `
[project]
name = "layer-deepseek"
revision = "1.0"

[profiles.default]
DEEPSEEK_API_KEY = { description = "DeepSeek returns Unauthorized: Authentication Fails (governor) without this key", required = true }

[profiles.development]
DEEPSEEK_API_KEY = { description = "DeepSeek API key for local agents", required = false, default = "" }

[scopes.deepseek]
secrets = ["DEEPSEEK_API_KEY"]
`,
    );
    writeFileSync(
      join(FIXTURE, "agents", "demo", "secretspec.toml"),
      `
[project]
name = "demo"
revision = "1.0"
extends = ["../../layers/deepseek"]

[profiles.development]

[scopes.demo]
secrets = ["DEEPSEEK_API_KEY"]
`,
    );
    const loaded = loadAgentSecretsSync(FIXTURE, "demo");
    expect(loaded.missingRequired).toContain("DEEPSEEK_API_KEY");
    expect(loaded.hints.DEEPSEEK_API_KEY).toContain(
      "Authentication Fails (governor)",
    );
    expect(() => assertRequiredSecrets(loaded)).toThrow(
      /Authentication Fails \(governor\)/,
    );
  });

  test("deepseek layer secretspec owns the governor hint", () => {
    const spec = readFileSync(
      join(import.meta.dir, "../../../layers/deepseek/secretspec.toml"),
      "utf8",
    );
    expect(spec).toContain("Authentication Fails (governor)");
    expect(readFileSync(join(import.meta.dir, "../../src/lib/session-secrets.ts"), "utf8")).not.toContain(
      "governor",
    );
  });

  test("falls back to secretspec env provider", () => {
    writeDemoSpec(true);
    const script = `
      import { loadAgentSecretsSync } from ${JSON.stringify(join(import.meta.dir, "../../src/lib/session-secrets.ts"))};
      const loaded = loadAgentSecretsSync(${JSON.stringify(FIXTURE)}, "demo");
      if (loaded.values.DEMO_TOKEN !== "from-os-env") process.exit(2);
      if (loaded.missingRequired.length !== 0) process.exit(3);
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
      missingRequired: [],
      hints: {},
    });
  });
});

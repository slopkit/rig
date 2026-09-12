import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  assertRequiredSecrets,
  formatMissingRequired,
  loadAgentSecretsSync,
  loadSessionSecrets,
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
    mkdirSync(join(FIXTURE, "layers", "demo-layer"), { recursive: true });
    mkdirSync(join(FIXTURE, "agents", "demo"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "layers", "demo-layer", "secretspec.toml"),
      `
[project]
name = "layer-demo"
revision = "1.0"

[profiles.default]
DEMO_TOKEN = { description = "Get a token from the demo console", required = true }

[profiles.development]
DEMO_TOKEN = { description = "demo token for local agents", required = false, default = "" }

[scopes.demo]
secrets = ["DEMO_TOKEN"]
`,
    );
    writeFileSync(
      join(FIXTURE, "agents", "demo", "secretspec.toml"),
      `
[project]
name = "demo"
revision = "1.0"
extends = ["../../layers/demo-layer"]

[profiles.development]

[scopes.demo]
secrets = ["DEMO_TOKEN"]
`,
    );
    const loaded = loadAgentSecretsSync(FIXTURE, "demo");
    expect(loaded.missingRequired).toContain("DEMO_TOKEN");
    expect(loaded.hints.DEMO_TOKEN).toBe("Get a token from the demo console");
    expect(() => assertRequiredSecrets(loaded)).toThrow(
      /Get a token from the demo console/,
    );
  });

  test("deepseek layer secret description does not mention the governor 401", () => {
    const layer = readFileSync(
      join(import.meta.dir, "../../../layers/deepseek/default.nix"),
      "utf8",
    );
    expect(layer).not.toContain("governor");
    expect(layer).not.toContain("Authentication Fails");
    expect(layer).toContain("DEEPSEEK_API_KEY");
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

  test("env fills a materialized secret with no development default and no .env", () => {
    const home = join(FIXTURE, "materialize-home");
    mkdirSync(join(home, "secrets"), { recursive: true });
    writeFileSync(
      join(home, "secrets", "slack-triggers.secretspec.toml"),
      `
[project]
name = "layer-slack-triggers"
revision = "1.0"

[profiles.default]
SLACK_SIGNING_SECRET = { description = "signing", required = true }

[profiles.development]
SLACK_SIGNING_SECRET = { description = "signing", required = false }

[scopes.slack-triggers]
secrets = ["SLACK_SIGNING_SECRET"]
`,
    );
    writeFileSync(
      join(home, "secretspec.toml"),
      `
[project]
name = "agent-slack-agent"
revision = "1.0"
extends = ["./secrets/slack-triggers.secretspec.toml"]

[profiles.default]

[profiles.development]
`,
    );
    const script = `
      import { join } from "node:path";
      import { loadSecretsFromManifest } from ${JSON.stringify(join(import.meta.dir, "../../src/lib/session-secrets.ts"))};
      const home = ${JSON.stringify(home)};
      const loaded = loadSecretsFromManifest(join(home, "secretspec.toml"), home);
      if (loaded.values.SLACK_SIGNING_SECRET !== "from-os-env") process.exit(2);
      if (loaded.missingRequired.length !== 0) process.exit(3);
    `;
    const result = Bun.spawnSync(["bun", "-e", script], {
      cwd: home,
      env: { ...process.env, SLACK_SIGNING_SECRET: "from-os-env" },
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

  test("loadSessionSecrets merges the workspace manifest with the session home", () => {
    mkdirSync(join(FIXTURE, "agents", "demo"), { recursive: true });
    mkdirSync(join(FIXTURE, "home"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "agents", "demo", "secretspec.toml"),
      `
[project]
name = "demo"
revision = "1.0"

[profiles.default]
WS_TOKEN = { description = "workspace only", required = false }
SHARED_TOKEN = { description = "workspace shared", required = false }

[profiles.development]
WS_TOKEN = { description = "workspace only", required = false, default = "from-workspace" }
SHARED_TOKEN = { description = "workspace shared", required = false, default = "from-workspace" }
`,
    );
    writeFileSync(
      join(FIXTURE, "home", "secretspec.toml"),
      `
[project]
name = "home"
revision = "1.0"

[profiles.default]
HOME_TOKEN = { description = "home only", required = false }
SHARED_TOKEN = { description = "home shared", required = false }

[profiles.development]
HOME_TOKEN = { description = "home only", required = false, default = "from-home" }
SHARED_TOKEN = { description = "home shared", required = false, default = "from-home" }
`,
    );
    const loaded = loadSessionSecrets(FIXTURE, "demo", join(FIXTURE, "home"));
    expect(loaded.values).toEqual({
      WS_TOKEN: "from-workspace",
      HOME_TOKEN: "from-home",
      SHARED_TOKEN: "from-home",
    });
    expect(loaded.missingRequired).toEqual([]);
  });

  test("loadSessionSecrets reads a session home manifest without a workspace agent", () => {
    mkdirSync(join(FIXTURE, "home"), { recursive: true });
    writeFileSync(
      join(FIXTURE, "home", "secretspec.toml"),
      `
[project]
name = "home"
revision = "1.0"

[profiles.default]
HOME_TOKEN = { description = "from home", required = true }

[profiles.development]
HOME_TOKEN = { description = "from home", required = false, default = "" }
`,
    );
    writeFileSync(join(FIXTURE, ".env"), "HOME_TOKEN=from-home\n");
    const loaded = loadSessionSecrets(FIXTURE, "missing-agent", join(FIXTURE, "home"));
    expect(loaded.values.HOME_TOKEN).toBe("from-home");
  });
});

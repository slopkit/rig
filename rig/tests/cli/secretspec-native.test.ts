import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { formatSecretSpecError, loadS3Credentials } from "../../src/lib/secretspec-s3.ts";

const FIXTURE = join(tmpdir(), `kit-secretspec-native-${process.pid}`);

afterEach(() => {
  rmSync(FIXTURE, { recursive: true, force: true });
});

describe("secretspec native addon", () => {
  test("patched SDK assigns native from loadNative", () => {
    const index = readFileSync(fileURLToPath(import.meta.resolve("secretspec")), "utf8");
    expect(index).toContain("const native = loadNative();");
  });

  test("loadS3Credentials reads dotenv through loadAsync", async () => {
    mkdirSync(FIXTURE, { recursive: true });
    writeFileSync(
      join(FIXTURE, "secretspec.toml"),
      `
[project]
name = "s3-native"
revision = "1.0"

[profiles.default]
AWS_ACCESS_KEY_ID = { description = "id", required = true }
AWS_SECRET_ACCESS_KEY = { description = "secret", required = true }

[scopes.s3]
secrets = ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"]
`,
    );
    writeFileSync(
      join(FIXTURE, ".env"),
      "AWS_ACCESS_KEY_ID=AKIATEST\nAWS_SECRET_ACCESS_KEY=secret-test\n",
    );
    await expect(loadS3Credentials(FIXTURE)).resolves.toEqual({
      accessKeyId: "AKIATEST",
      secretAccessKey: "secret-test",
      sessionToken: undefined,
      region: "us-east-1",
      endpoint: undefined,
    });
  });
});

describe("formatSecretSpecError", () => {
  test("maps missing manifest and keyring failures to a one-line hint", () => {
    expect(
      formatSecretSpecError({
        message: "No secretspec.toml found in current or any parent directory",
        kind: "no_manifest",
      }),
    ).toMatch(/secretspec.toml/);
    expect(
      formatSecretSpecError({
        message: "Keyring error: No default store has been set",
        kind: "keyring",
      }),
    ).toMatch(/secretspec config global init|\.env/);
  });
});

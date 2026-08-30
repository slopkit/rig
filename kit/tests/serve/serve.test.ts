import { describe, expect, test, afterAll } from "bun:test";
import { existsSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { generateDevCerts } from "../../../scripts/gen-dev-certs.ts";
import { serveRuntime, stopTestServe } from "../../src/lib/serve.ts";

const CERT_DIR = join(tmpdir(), `kit-certs-${process.pid}`);
const ROOT = join(import.meta.dir, "../../..");

describe("generateDevCerts", () => {
  test("writes cert and key pem files", async () => {
    rmSync(CERT_DIR, { recursive: true, force: true });
    const paths = await generateDevCerts(CERT_DIR);
    expect(existsSync(paths.cert)).toBe(true);
    expect(existsSync(paths.key)).toBe(true);
  });
});

describe("kit serve", () => {
  const port = 19443 + (process.pid % 200);

  afterAll(() => {
    stopTestServe();
    rmSync(CERT_DIR, { recursive: true, force: true });
  });

  test("serveRuntime becomes healthy over HTTPS", async () => {
    delete process.env.KIT_TLS_CERT;
    delete process.env.KIT_TLS_KEY;
    await serveRuntime({
      root: ROOT,
      port,
      token: "serve-test-token",
      replace: false,
      certDir: CERT_DIR,
    });

    const health = await fetch(`https://127.0.0.1:${port}/healthz`, {
      // @ts-expect-error Bun tls
      tls: { rejectUnauthorized: false },
    });
    expect(health.ok).toBe(true);
    expect(((await health.json()) as { service: string }).service).toBe("kit-runtime");
  }, 15000);
});

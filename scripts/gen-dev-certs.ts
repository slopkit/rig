/**
 * Generate a self-signed TLS cert pair for local kit runtime.
 *
 * Usage:
 *   bun run scripts/gen-dev-certs.ts [--out DIR]
 *
 * Defaults to `.kit/certs/` under the monorepo root (or cwd).
 */
import { existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { $ } from "bun";

export type CertPaths = { cert: string; key: string; dir: string };

export function defaultCertDir(root = process.cwd()): string {
  return join(root, ".kit", "certs");
}

export async function generateDevCerts(
  outDir: string,
  opts?: { force?: boolean; days?: number },
): Promise<CertPaths> {
  mkdirSync(outDir, { recursive: true });
  const cert = join(outDir, "dev.crt");
  const key = join(outDir, "dev.key");
  if (!opts?.force && existsSync(cert) && existsSync(key)) {
    return { cert, key, dir: outDir };
  }
  const days = opts?.days ?? 365;
  const result = await $`openssl req -x509 -newkey rsa:2048 -nodes -keyout ${key} -out ${cert} -days ${days} -subj /CN=localhost`.quiet();
  if (result.exitCode !== 0) {
    throw new Error(`openssl failed: ${result.stderr.toString()}`);
  }
  return { cert, key, dir: outDir };
}

if (import.meta.main) {
  const args = Bun.argv.slice(2);
  let out = defaultCertDir();
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--out" && args[i + 1]) out = args[++i];
  }
  const paths = await generateDevCerts(out, { force: args.includes("--force") });
  console.log(paths.cert);
  console.log(paths.key);
}

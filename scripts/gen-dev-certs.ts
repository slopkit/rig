/**
 * Generate a self-signed TLS cert pair for local rig runtime.
 *
 * Usage:
 *   bun run scripts/gen-dev-certs.ts [--out DIR]
 *
 * Defaults to `.rig/certs/` under the monorepo root (or cwd).
 */
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { generate } from "selfsigned";

export type CertPaths = { cert: string; key: string; dir: string };

export function defaultCertDir(root = process.cwd()): string {
  return join(root, ".rig", "certs");
}

export async function generateDevCerts(
  outDir: string,
  opts?: { force?: boolean; days?: number },
): Promise<CertPaths> {
  mkdirSync(outDir, { recursive: true });
  const cert = join(outDir, "dev.crt");
  const key = join(outDir, "dev.key");
  if (!opts?.force && (await Bun.file(cert).exists()) && (await Bun.file(key).exists())) {
    return { cert, key, dir: outDir };
  }
  const days = opts?.days ?? 365;
  const pems = await generate([{ name: "commonName", value: "localhost" }], {
    days,
    keySize: 2048,
    algorithm: "sha256",
  });
  await Bun.write(cert, pems.cert);
  await Bun.write(key, pems.private);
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

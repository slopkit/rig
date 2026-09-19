import { copyFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";

/** Checked-in self-signed localhost pair so TLS tests do not need openssl on PATH. */
export function writeTestTlsPair(dir: string): { cert: string; key: string } {
  mkdirSync(dir, { recursive: true });
  const cert = join(dir, "cert.pem");
  const key = join(dir, "key.pem");
  copyFileSync(join(import.meta.dir, "fixtures/localhost-cert.pem"), cert);
  copyFileSync(join(import.meta.dir, "fixtures/localhost-key.pem"), key);
  return { cert, key };
}

/**
 * Listen as the rig runtime (TLS HTTP).
 *
 * Used by `bun run runtime/src/server.ts` and by a compiled `rig runtime __listen`.
 *
 * Env:
 *   RIG_RUNTIME_TOKEN / KIT_RUNTIME_TOKEN  — Bearer token (required)
 *   RIG_RUNTIME_PORT / KIT_RUNTIME_PORT    — default 7443
 *   RIG_TLS_CERT / KIT_TLS_CERT, RIG_TLS_KEY / KIT_TLS_KEY — PEM paths
 *   RIG_RUNTIME_PLAIN / KIT_RUNTIME_PLAIN  — "1" to listen HTTP (TLS terminator)
 */
import { join } from "node:path";
import { createRuntimeApp } from "./app.ts";
import { openSessionDb } from "./session-db.ts";
import { kitDataDir } from "./session-fs.ts";
import { createPersistedSessionStore } from "./sessions.ts";

function envFirst(...keys: string[]): string | undefined {
  for (const key of keys) {
    const value = process.env[key];
    if (value && value.length > 0) return value;
  }
  return undefined;
}

export async function listenRuntime(): Promise<void> {
  const token = envFirst("RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN") || "";
  const port = Number(envFirst("RIG_RUNTIME_PORT", "KIT_RUNTIME_PORT") || "7443");
  const certPath = envFirst("RIG_TLS_CERT", "KIT_TLS_CERT");
  const keyPath = envFirst("RIG_TLS_KEY", "KIT_TLS_KEY");
  const plain =
    envFirst("RIG_RUNTIME_PLAIN", "KIT_RUNTIME_PLAIN") === "1" ||
    envFirst("RIG_RUNTIME_PLAIN", "KIT_RUNTIME_PLAIN") === "true";

  if (!plain && (!certPath || !keyPath)) {
    console.error(
      "RIG_TLS_CERT and RIG_TLS_KEY are required (TLS is mandatory). For local dev:\n" +
        "  openssl req -x509 -newkey rsa:2048 -nodes -keyout /tmp/rig-key.pem -out /tmp/rig-cert.pem -days 365 -subj /CN=localhost\n" +
        "  RIG_TLS_CERT=/tmp/rig-cert.pem RIG_TLS_KEY=/tmp/rig-key.pem RIG_RUNTIME_TOKEN=dev bun run runtime/src/server.ts\n" +
        "Behind a TLS terminator set RIG_RUNTIME_PLAIN=1 instead.",
    );
    process.exit(1);
  }
  if (!token) {
    console.error("RIG_RUNTIME_TOKEN is required");
    process.exit(1);
  }

  const dataDir = kitDataDir();
  try {
    openSessionDb(dataDir);
  } catch (e) {
    console.error(`rig runtime: cannot open ${join(dataDir, "rigdb.sqlite")}: ${e}`);
    process.exit(1);
  }
  const store = createPersistedSessionStore(dataDir);
  const app = createRuntimeApp({ token, store });
  void store.recover();
  if (plain) {
    app.listen({ port });
    console.log(`rig runtime listening on http://0.0.0.0:${app.server?.port ?? port}`);
  } else {
    app.listen({
      port,
      tls: {
        cert: Bun.file(certPath!),
        key: Bun.file(keyPath!),
      },
    });
    console.log(`rig runtime listening on https://127.0.0.1:${app.server?.port ?? port}`);
  }
}

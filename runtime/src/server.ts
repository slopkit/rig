/**
 * kit runtime — TLS HTTP supervisor entrypoint (Elysia).
 *
 * Env:
 *   KIT_RUNTIME_TOKEN  — Bearer token (required)
 *   KIT_RUNTIME_PORT   — default 7443
 *   KIT_TLS_CERT / KIT_TLS_KEY — PEM paths (required for listen)
 *
 * Layout:
 *   app.ts              — createRuntimeApp()
 *   routes/             — Elysia route modules (wiring only)
 *   handlers/           — request/WS business handlers
 *   sessions.ts, acp.ts, attach.ts, auth.ts, backends/
 */
import { createRuntimeApp, store, acpBridge } from "./app.ts";
import { extractAccessToken } from "./auth.ts";

export { createRuntimeApp, store, acpBridge };
export { extractAccessToken };

const token = process.env.KIT_RUNTIME_TOKEN || "";
const port = Number(process.env.KIT_RUNTIME_PORT || "7443");
const certPath = process.env.KIT_TLS_CERT;
const keyPath = process.env.KIT_TLS_KEY;

if (import.meta.main) {
  if (!certPath || !keyPath) {
    console.error(
      "KIT_TLS_CERT and KIT_TLS_KEY are required (TLS is mandatory). For local dev:\n" +
        "  openssl req -x509 -newkey rsa:2048 -nodes -keyout /tmp/kit-key.pem -out /tmp/kit-cert.pem -days 365 -subj /CN=localhost\n" +
        "  KIT_TLS_CERT=/tmp/kit-cert.pem KIT_TLS_KEY=/tmp/kit-key.pem KIT_RUNTIME_TOKEN=dev bun run runtime/src/server.ts",
    );
    process.exit(1);
  }
  if (!token) {
    console.error("KIT_RUNTIME_TOKEN is required");
    process.exit(1);
  }

  const app = createRuntimeApp({ token });
  app.listen({
    port,
    tls: {
      cert: Bun.file(certPath),
      key: Bun.file(keyPath),
    },
  });

  console.log(`kit runtime listening on https://127.0.0.1:${app.server?.port ?? port}`);
}

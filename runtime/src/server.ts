/**
 * kit runtime — TLS HTTP supervisor API (Elysia).
 *
 * Env:
 *   KIT_RUNTIME_TOKEN  — Bearer token (required)
 *   KIT_RUNTIME_PORT   — default 7443
 *   KIT_TLS_CERT / KIT_TLS_KEY — PEM paths (required for listen)
 */
import { Elysia } from "elysia";
import { SessionStore } from "./sessions.ts";
import { requireBearer } from "./auth.ts";
import {
  createAcpBridge,
  handleAcpRequest,
  type JsonRpcRequest,
} from "./acp.ts";
import {
  attachInfo,
  closeAttachPty,
  openAttachPty,
  writeAttachPty,
} from "./attach.ts";

const token = process.env.KIT_RUNTIME_TOKEN || "";
const port = Number(process.env.KIT_RUNTIME_PORT || "7443");
const certPath = process.env.KIT_TLS_CERT;
const keyPath = process.env.KIT_TLS_KEY;

const store = new SessionStore();
const acpBridge = createAcpBridge();

export function extractAccessToken(req: Request, url: URL): string | undefined {
  const header = req.headers.get("authorization") || "";
  const match = /^Bearer\s+(.+)$/i.exec(header);
  if (match?.[1]) return match[1].trim();
  const q = url.searchParams.get("access_token") || url.searchParams.get("token");
  return q?.trim() || undefined;
}

export function createRuntimeApp(opts?: {
  token?: string;
  store?: SessionStore;
}) {
  const runtimeToken = opts?.token ?? token;
  const sessions = opts?.store ?? store;
  const bridge = acpBridge;

  return (
    new Elysia({
      name: "kit-runtime",
      // PTY attach stays open while idle between keystrokes
      websocket: { idleTimeout: 0 },
    })
      .get("/healthz", () => ({ ok: true, service: "kit-runtime" }))
      .ws("/v1/sessions/:id/attach/ws", {
        beforeHandle({ request, params, set }) {
          const url = new URL(request.url);
          const presented = extractAccessToken(request, url);
          if (!runtimeToken || presented !== runtimeToken) {
            set.status = 401;
            return { error: "unauthorized" };
          }
          const session = sessions.get(params.id);
          if (!session) {
            set.status = 404;
            return { error: "not found" };
          }
        },
        open(ws) {
          const id = (ws.data.params as { id: string }).id;
          const session = sessions.get(id);
          if (!session) {
            ws.close(1008, "session gone");
            return;
          }
          openAttachPty(ws, session);
        },
        message(ws, message) {
          // Keep PTY bytes as opaque text — do not rely on JSON body schema.
          writeAttachPty(ws, message);
        },
        close(ws) {
          closeAttachPty(ws);
        },
      })
      .group("/v1", (app) =>
        app
          .onBeforeHandle(({ request, set }) => {
            const unauthorized = requireBearer(request, runtimeToken);
            if (unauthorized) {
              set.status = 401;
              return { error: "unauthorized" };
            }
          })
          .post("/sessions", async ({ body, set }) => {
            const input = body as {
              name?: string;
              agent?: string;
              backend?: "nix" | "firecracker";
              work?: { prompt?: string; event?: unknown };
            };
            if (!input?.agent) {
              set.status = 400;
              return { error: "agent is required" };
            }
            try {
              const session = await sessions.create({
                name: input.name,
                agent: input.agent,
                backend: input.backend,
                work: input.work,
              });
              set.status = 201;
              return session;
            } catch (e) {
              set.status = 400;
              return { error: String(e) };
            }
          })
          .get("/sessions", () => ({ sessions: sessions.list() }))
          .get("/sessions/by-name/:name", ({ params, set }) => {
            const session = sessions.getByName(params.name);
            if (!session) {
              set.status = 404;
              return { error: "not found" };
            }
            return session;
          })
          .get("/sessions/:id", ({ params, set }) => {
            const session = sessions.get(params.id);
            if (!session) {
              set.status = 404;
              return { error: "not found" };
            }
            return session;
          })
          .get("/sessions/:id/attach", ({ params, request, set }) => {
            const session = sessions.get(params.id);
            if (!session) {
              set.status = 404;
              return { error: "not found" };
            }
            return attachInfo(session, new URL(request.url).origin);
          })
          .post("/sessions/:id/acp", async ({ params, body, set }) => {
            const session = sessions.get(params.id);
            if (!session) {
              set.status = 404;
              return { error: "not found" };
            }
            return handleAcpRequest(bridge, session, body as JsonRpcRequest);
          })
          .post("/sessions/:id/suspend", async ({ params, set }) => {
            try {
              return await sessions.suspend(params.id);
            } catch (e) {
              const msg = String(e);
              set.status = /not found/i.test(msg) ? 404 : 400;
              return { error: msg };
            }
          })
          .post("/sessions/:id/resume", async ({ params, set }) => {
            try {
              return await sessions.resume(params.id);
            } catch (e) {
              const msg = String(e);
              set.status = /not found/i.test(msg) ? 404 : 400;
              return { error: msg };
            }
          }),
      )
      .onError(({ error, set }) => {
        // Avoid leaking stack traces on unknown routes
        if (set.status === 404) return { error: "not found" };
        return { error: String(error) };
      })
  );
}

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

  const app = createRuntimeApp();
  app.listen({
    port,
    tls: {
      cert: Bun.file(certPath),
      key: Bun.file(keyPath),
    },
  });

  console.log(`kit runtime listening on https://127.0.0.1:${app.server?.port ?? port}`);
}

export { store, acpBridge };

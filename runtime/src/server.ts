/**
 * kit runtime — TLS HTTP supervisor API.
 *
 * Env:
 *   KIT_RUNTIME_TOKEN  — Bearer token (required)
 *   KIT_RUNTIME_PORT   — default 7443
 *   KIT_TLS_CERT / KIT_TLS_KEY — PEM paths (required for listen; generate for local dev)
 */
import { SessionStore } from "./sessions.ts";
import { requireBearer } from "./auth.ts";
import {
  attachInfo,
  createAcpBridge,
  handleAcpRequest,
  type JsonRpcRequest,
} from "./acp.ts";

const token = process.env.KIT_RUNTIME_TOKEN || "";
const port = Number(process.env.KIT_RUNTIME_PORT || "7443");
const certPath = process.env.KIT_TLS_CERT;
const keyPath = process.env.KIT_TLS_KEY;

const store = new SessionStore();
const acpBridge = createAcpBridge();

async function handler(req: Request): Promise<Response> {
  const url = new URL(req.url);

  if (req.method === "GET" && url.pathname === "/healthz") {
    return Response.json({ ok: true, service: "kit-runtime" });
  }

  const unauthorized = requireBearer(req, token);
  if (unauthorized) return unauthorized;

  if (req.method === "POST" && url.pathname === "/v1/sessions") {
    const body = (await req.json()) as {
      name?: string;
      agent: string;
      backend?: "nix" | "firecracker";
      work?: { prompt?: string; event?: unknown };
    };
    if (!body.agent) {
      return Response.json({ error: "agent is required" }, { status: 400 });
    }
    try {
      const session = await store.create(body);
      return Response.json(session, { status: 201 });
    } catch (e) {
      return Response.json({ error: String(e) }, { status: 400 });
    }
  }

  if (req.method === "GET" && url.pathname === "/v1/sessions") {
    return Response.json({ sessions: store.list() });
  }

  if (req.method === "GET" && url.pathname.startsWith("/v1/sessions/by-name/")) {
    const name = decodeURIComponent(url.pathname.slice("/v1/sessions/by-name/".length));
    const session = store.getByName(name);
    if (!session) return Response.json({ error: "not found" }, { status: 404 });
    return Response.json(session);
  }

  const acpMatch = /^\/v1\/sessions\/([^/]+)\/acp$/.exec(url.pathname);
  if (acpMatch && req.method === "POST") {
    const session = store.get(acpMatch[1]);
    if (!session) return Response.json({ error: "not found" }, { status: 404 });
    const rpc = (await req.json()) as JsonRpcRequest;
    const result = await handleAcpRequest(acpBridge, session, rpc);
    return Response.json(result);
  }

  const attachMatch = /^\/v1\/sessions\/([^/]+)\/attach$/.exec(url.pathname);
  if (attachMatch && req.method === "GET") {
    const session = store.get(attachMatch[1]);
    if (!session) return Response.json({ error: "not found" }, { status: 404 });
    return Response.json(attachInfo(session, url.origin));
  }

  const idMatch = /^\/v1\/sessions\/([^/]+)$/.exec(url.pathname);
  if (req.method === "GET" && idMatch) {
    const session = store.get(idMatch[1]);
    if (!session) return Response.json({ error: "not found" }, { status: 404 });
    return Response.json(session);
  }

  return Response.json({ error: "not found" }, { status: 404 });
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

  const server = Bun.serve({
    port,
    tls: {
      cert: Bun.file(certPath),
      key: Bun.file(keyPath),
    },
    fetch: handler,
  });

  console.log(`kit runtime listening on https://127.0.0.1:${server.port}`);
}

export { handler, store, acpBridge };

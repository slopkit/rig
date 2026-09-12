import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import {
  matchRoute,
  readTriggerProviders,
} from "../triggers/catalog.ts";
import {
  interpolateMessage,
  verifyProviderAuth,
  type AuthContext,
} from "../triggers/auth.ts";

/**
 * Webhook ingress: `POST /v1/agents/:agent/<route>`.
 *
 * NOT behind `bearerGuard` — the provider secret is the credential. The
 * runtime is vendor-blind: it reads `trigger-providers.json` from the
 * materialized agent home and matches the route + auth declared there.
 *
 * Task 5 scope: resolve agent, match route, verify auth, return 202. Kind
 * match, respond challenge, dedup, handler spawn, and session upsert land in
 * later tasks.
 *
 * Registered via `onRequest` so we control path matching without relying on
 * Elysia param-wildcard routing.
 */
export function webhookRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "webhooks" }).onRequest(async ({ request }) => {
    if (request.method !== "POST") return;
    const url = new URL(request.url);
    const path = url.pathname;
    const prefix = "/v1/agents/";
    if (!path.startsWith(prefix)) return;
    const after = path.slice(prefix.length);
    const slash = after.indexOf("/");
    if (slash <= 0) return;

    const agent = after.slice(0, slash);
    const rest = after.slice(slash + 1);

    const resolveHome = deps.agentHomeFor ?? defaultAgentHomeFor;
    const home = resolveHome(agent);
    if (!home) return json(404, { error: "agent not found" });

    const catalog = readTriggerProviders(home);
    if (!catalog || catalog.providers.length === 0) {
      return json(404, { error: "no trigger routes for agent" });
    }

    const match = matchRoute(rest, catalog.providers);
    if (!match) return json(404, { error: "no matching route" });
    const { provider } = match;

    const resolveSecret = deps.secretsFor ?? defaultSecretsFor;
    const secret = resolveSecret(agent, provider.auth.env);
    if (!secret) return json(503, { error: `missing secret: ${provider.auth.env}` });

    const body = await request.text();
    const headers: Record<string, string> = {};
    for (const [k, v] of request.headers) {
      headers[k.toLowerCase()] = v;
    }
    const ctx: AuthContext = {
      headers,
      query: url.searchParams,
      body,
    };

    if (!verifyProviderAuth(provider, secret, ctx)) {
      return json(401, { error: "unauthorized" });
    }

    // Task 5: auth passed. Kind match, respond, dedup, dispatch are later tasks.
    return json(202, { ok: true });
  });
}

function json(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

/** Production default: look up pulled images via `local-images`. */
function defaultAgentHomeFor(_agent: string): string | null {
  // Task 5: tests always inject. Production wiring to local-images is a
  // follow-up; returning null here means a missing injection is a 404, not a
  // crash.
  return null;
}

function defaultSecretsFor(_agent: string, _env: string): string | undefined {
  return undefined;
}

// Re-export for Task 6 (respond challenge will use Mustache over payload).
export { interpolateMessage };

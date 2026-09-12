import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import {
  matchRoute,
  readTriggerProviders,
  readTriggers,
} from "../triggers/catalog.ts";
import { runMatchingHandlers } from "../triggers/handler.ts";
import { agentSecretValues } from "../triggers/secrets.ts";
import {
  interpolateMessage,
  verifyProviderAuth,
  type AuthContext,
} from "../triggers/auth.ts";
import { matchKinds } from "../triggers/match.ts";
import {
  dedupKey,
  isDuplicate,
  recordDedup,
} from "../triggers/dedup.ts";
import { renderTemplate } from "../triggers/mustache.ts";
import { deliverTriggerPrompts } from "../triggers/prompt.ts";
import { kitDataDir } from "../session-fs.ts";
import { storeRootDir } from "../image-outputs.ts";
import {
  findAgentMaterializePath,
  openRigDb,
} from "../../../rig/src/lib/local-images.ts";

/**
 * Webhook ingress: `POST /v1/agents/:agent/<route>`.
 *
 * NOT behind `bearerGuard` — the provider secret is the credential. The
 * runtime is vendor-blind: it reads `trigger-providers.json` from the
 * materialized agent home and matches the route + auth declared there.
 *
 * Task 5: resolve agent, match route, verify auth.
 * Task 6: parse body, match kinds, render `respond` (200), dedup (204), else
 * accept (202). Task 7: fan out handler triggers as `bun` children. Session
 * upsert / Mustache prompts land in Task 8.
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

    const secrets = (deps.agentSecrets ?? defaultAgentSecrets)(agent, home);
    const secret = secrets[provider.auth.env];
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

    // Parse JSON payload when the content type says so (or is absent — real
    // webhooks through proxies sometimes drop the header). Otherwise payload
    // is null and `body` stays the raw string (HMAC already verified above).
    const contentType = headers["content-type"] ?? "";
    let payload: unknown = null;
    if (body.length > 0 && (contentType === "" || contentType.includes("json"))) {
      try {
        payload = JSON.parse(body);
      } catch {
        payload = null;
      }
    }

    // No kinds declared → provider accepts everything (Task 5 behavior).
    const kindEntries = Object.entries(provider.kinds);
    if (kindEntries.length === 0) {
      return json(202, { ok: true });
    }

    const matched = matchKinds(provider, { headers, payload });
    if (matched.length === 0) {
      return new Response(null, { status: 204 });
    }

    // Step 7: a kind with `respond` short-circuits with a 200.
    const responder = matched.find((m) => m.kind.respond);
    if (responder?.kind.respond) {
      const rendered = renderTemplate(responder.kind.respond.body, {
        payload,
        headers,
        query: url.searchParams,
        body,
      });
      return new Response(rendered, {
        status: 200,
        headers: {
          "content-type": responder.kind.respond.contentType ?? "application/json",
        },
      });
    }

    // Step 8: dedup. The first matching kind supplies the dedup config.
    const first = matched[0]!;
    const key = dedupKey(first.kind, { headers, payload });
    if (key !== undefined) {
      if (isDuplicate(agent, first.name, key)) {
        return new Response(null, { status: 204 });
      }
      recordDedup(agent, first.name, key);
    }

    // Step 9: fan out handler triggers (Task 7). Prompt-only triggers are
    // ignored here; session upsert / Mustache prompts land in Task 8. A
    // non-zero handler exit is logged and never changes the 202.
    const triggersFile = readTriggers(home);
    if (triggersFile && triggersFile.triggers.length > 0) {
      const matchedKindNames = matched.map((m) => m.name);
      const stdin = JSON.stringify({ headers, query: queryRecord(url.searchParams), payload, body });
      await runMatchingHandlers({
        home,
        triggers: triggersFile.triggers,
        providerId: provider.id,
        matchedKindNames,
        routeParams: match.params,
        secrets,
        stdin,
      });

      // Step 9b (Task 8): fan out prompt triggers — render with Mustache,
      // upsert the session, and queue the harness run per session id. The
      // 202 is returned once prompts are accepted; a stopped/failed session
      // flips the response to 409.
      const promptResult = await deliverTriggerPrompts({
        home,
        triggers: triggersFile.triggers,
        providerId: provider.id,
        matchedKindNames,
        routeParams: match.params,
        agent,
        renderCtx: { payload, headers, query: url.searchParams, body },
        deps: {
          store: deps.store,
          acp: deps.acp,
          runHarness: deps.triggerRunHarness,
        },
      });
      if (promptResult.status === 409) {
        return json(409, { error: "session is not running" });
      }
      return json(202, {
        ok: true,
        ...(promptResult.session !== undefined
          ? { session: promptResult.session }
          : {}),
      });
    }

    return json(202, { ok: true });
  });
}

function queryRecord(query: URLSearchParams): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of query) out[k] = v;
  return out;
}

function json(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

/** Production default: look up pulled images via `local-images`. */
function defaultAgentHomeFor(agent: string): string | null {
  try {
    const db = openRigDb(kitDataDir());
    try {
      return findAgentMaterializePath(db, agent, storeRootDir());
    } finally {
      db.close();
    }
  } catch {
    return null;
  }
}

/** Production default: secretspec SDK over the materialized agent manifest. */
function defaultAgentSecrets(_agent: string, home: string): Record<string, string> {
  return agentSecretValues(home);
}

// Re-export for Task 6 (respond challenge renders via Mustache over payload).
export { interpolateMessage };

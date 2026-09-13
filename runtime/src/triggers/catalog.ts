/**
 * Trigger provider catalog reader.
 *
 * Reads `trigger-providers.json` from a materialized agent home. The runtime
 * is vendor-blind: it only consumes the catalog shape produced by the engine
 * flake (`modules/agent/*`), never a vendor name.
 */
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

export type HmacAuth = {
  header: string;
  /** `sha256` in v1; the verifier fails closed on anything else. */
  algorithm?: string;
  prefix: string;
  message: string;
};

export type ProviderAuth = {
  env: string;
  header?: string;
  hmac?: HmacAuth;
};

export type ProviderRoute = {
  path: string;
};

export type ProviderKind = {
  match?: Record<string, unknown>;
  dedup?: { header?: string | null; payload?: string };
  respond?: { contentType?: string; body: string };
};

export type TriggerProvider = {
  id: string;
  auth: ProviderAuth;
  routes: ProviderRoute[];
  kinds: Record<string, ProviderKind>;
};

export type TriggerProvidersFile = {
  providers: TriggerProvider[];
};

/**
 * `materialize.nix` writes `providers` as an id-keyed attrset (`{ slack: {…} }`)
 * because that is the shape the engine `triggers-catalog` check asserts. The
 * runtime works with a list, so normalize here — the provider `id` field is
 * authoritative, the key is the fallback.
 */
function normalizeProviders(value: unknown): TriggerProvider[] | null {
  if (Array.isArray(value)) return value as TriggerProvider[];
  if (!value || typeof value !== "object") return null;
  return Object.entries(value as Record<string, TriggerProvider>).map(
    ([id, provider]) => ({ ...provider, id: provider.id ?? id }),
  );
}

export type TriggersFile = {
  triggers: Array<{
    name: string;
    provider: string;
    kind: string;
    prompt?: string;
    handler?: string;
    session?: string | null;
  }>;
};

export function readTriggerProviders(home: string): TriggerProvidersFile | null {
  const file = join(home, "trigger-providers.json");
  if (!existsSync(file)) return null;
  try {
    const raw = readFileSync(file, "utf8");
    const parsed = JSON.parse(raw) as { providers?: unknown };
    if (!parsed) return null;
    const providers = normalizeProviders(parsed.providers);
    if (!providers) return null;
    return { providers };
  } catch {
    return null;
  }
}

export function readTriggers(home: string): TriggersFile | null {
  const file = join(home, "triggers.json");
  if (!existsSync(file)) return null;
  try {
    const raw = readFileSync(file, "utf8");
    const parsed = JSON.parse(raw) as TriggersFile;
    if (!parsed || !Array.isArray(parsed.triggers)) return null;
    return parsed;
  } catch {
    return null;
  }
}

/**
 * Match a remaining path (after `/v1/agents/:agent/`) against a provider route.
 * Routes may contain `:trigger`-style params. Returns the matched provider and
 * any extracted params, or null.
 */
export function matchRoute(
  rest: string,
  providers: TriggerProvider[],
): { provider: TriggerProvider; params: Record<string, string> } | null {
  const segments = rest.split("/").filter((s) => s.length > 0);
  for (const provider of providers) {
    for (const route of provider.routes) {
      const pattern = route.path.split("/").filter((s) => s.length > 0);
      if (pattern.length !== segments.length) continue;
      const params: Record<string, string> = {};
      let ok = true;
      for (let i = 0; i < pattern.length; i++) {
        const pat = pattern[i]!;
        const seg = segments[i]!;
        if (pat.startsWith(":")) {
          params[pat.slice(1)] = seg;
        } else if (pat !== seg) {
          ok = false;
          break;
        }
      }
      if (ok) return { provider, params };
    }
  }
  return null;
}

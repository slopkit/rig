/**
 * Kind matching for a trigger provider.
 *
 * Vendor-blind. `match` is a record of `payload.<json path>` or `<header name>`
 * → expected string (or list of strings). Header names are matched
 * case-insensitively. JSON paths split on `.` and walk objects only — arrays
 * are not indexed in v1.
 */
import type { ProviderKind, TriggerProvider } from "./catalog.ts";

export type MatchContext = {
  headers: Record<string, string>;
  payload: unknown;
};

/**
 * Resolve a dotted JSON path against `payload`. Walks objects only; returns
 * `undefined` if any step is missing, null, an array, or a non-object. The
 * final value is only valid if it is a string.
 */
export function resolveJsonPath(payload: unknown, path: string): string | undefined {
  const parts = path.split(".");
  let cur: unknown = payload;
  for (const part of parts) {
    if (cur === null || typeof cur !== "object" || Array.isArray(cur)) return undefined;
    cur = (cur as Record<string, unknown>)[part];
  }
  return typeof cur === "string" ? cur : undefined;
}

function matchValue(actual: string | undefined, expected: unknown): boolean {
  if (actual === undefined) return false;
  if (Array.isArray(expected)) {
    return expected.some((e) => typeof e === "string" && e === actual);
  }
  return typeof expected === "string" && expected === actual;
}

/**
 * Whether a single kind matches the request. A kind with no `match` declared
 * always matches (it is an unconditional kind, e.g. a catch-all).
 */
export function kindMatches(kind: ProviderKind, ctx: MatchContext): boolean {
  const match = kind.match;
  if (!match) return true;
  for (const [key, expected] of Object.entries(match)) {
    let actual: string | undefined;
    if (key.startsWith("payload.")) {
      actual = resolveJsonPath(ctx.payload, key.slice("payload.".length));
    } else {
      actual = ctx.headers[key.toLowerCase()];
    }
    if (!matchValue(actual, expected)) return false;
  }
  return true;
}

/**
 * All matching kinds for a provider, in declaration order. The caller decides
 * which to act on (a kind with `respond` short-circuits; otherwise the first
 * matching kind supplies the dedup key).
 */
export function matchKinds(
  provider: TriggerProvider,
  ctx: MatchContext,
): Array<{ name: string; kind: ProviderKind }> {
  const matched: Array<{ name: string; kind: ProviderKind }> = [];
  for (const [name, kind] of Object.entries(provider.kinds)) {
    if (kindMatches(kind, ctx)) matched.push({ name, kind });
  }
  return matched;
}

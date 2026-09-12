/**
 * Webhook auth: HMAC + shared-token verification.
 *
 * Vendor-blind. Only the provider catalog (from `trigger-providers.json`)
 * decides which headers and message template to use.
 */
import { createHmac } from "node:crypto";
import { tokensEqual } from "../auth.ts";
import type { TriggerProvider } from "./catalog.ts";

export type AuthContext = {
  headers: Record<string, string>;
  query: URLSearchParams;
  body: string;
};

/**
 * Small interpolator for `{{headers.*}}`, `{{query.*}}`, `{{body}}`.
 *
 * Deliberately not Mustache: an HMAC message must reproduce the vendor's bytes
 * exactly, so it cannot go through a renderer with escaping, lambdas or
 * sections. It also runs before the body is parsed, so `payload.*` is not
 * available here — vendors sign the raw body, timestamps and headers.
 */
export function interpolateMessage(template: string, ctx: AuthContext): string {
  return template.replace(/\{\{([^}]+)\}\}/g, (_match, key: string) => {
    const k = key.trim();
    if (k === "body") return ctx.body;
    if (k.startsWith("headers.")) return ctx.headers[k.slice(8).toLowerCase()] ?? "";
    if (k.startsWith("query.")) return ctx.query.get(k.slice(6)) ?? "";
    return "";
  });
}

/** The only digest the verifier implements; `trigger-provider.nix` enforces it too. */
const SUPPORTED_HMAC_ALGORITHM = "sha256";

export function verifyHmac(
  provider: TriggerProvider,
  secret: string,
  ctx: AuthContext,
): boolean {
  const hmac = provider.auth.hmac;
  if (!hmac) return true;
  const algorithm = hmac.algorithm ?? SUPPORTED_HMAC_ALGORITHM;
  if (algorithm !== SUPPORTED_HMAC_ALGORITHM) return false;
  const header = ctx.headers[hmac.header.toLowerCase()];
  if (!header) return false;
  const message = interpolateMessage(hmac.message ?? "{{body}}", ctx);
  const expected =
    hmac.prefix + createHmac(algorithm, secret).update(message).digest("hex");
  return tokensEqual(header, expected);
}

export function verifyToken(
  provider: TriggerProvider,
  secret: string,
  ctx: AuthContext,
): boolean {
  const headerName = provider.auth.header;
  if (!headerName) return true;
  const header = ctx.headers[headerName.toLowerCase()];
  if (!header) return false;
  return tokensEqual(header, secret);
}

/**
 * Fail closed: a provider that declares neither a token header nor an HMAC has
 * no credential to check, so the route is never open. `exportTriggerProvider`
 * rejects that at eval time; this is the second gate for a hand-written or
 * stale catalog.
 */
export function verifyProviderAuth(
  provider: TriggerProvider,
  secret: string,
  ctx: AuthContext,
): boolean {
  if (!provider.auth.header && !provider.auth.hmac) return false;
  if (!verifyHmac(provider, secret, ctx)) return false;
  if (!verifyToken(provider, secret, ctx)) return false;
  return true;
}

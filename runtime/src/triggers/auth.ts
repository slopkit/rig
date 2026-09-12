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
 * Full Mustache (sections, `payload.*`) is Task 6.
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

export function verifyHmac(
  provider: TriggerProvider,
  secret: string,
  ctx: AuthContext,
): boolean {
  const hmac = provider.auth.hmac;
  if (!hmac) return true;
  const header = ctx.headers[hmac.header.toLowerCase()];
  if (!header) return false;
  const message = interpolateMessage(hmac.message ?? "{{body}}", ctx);
  const expected = hmac.prefix + createHmac("sha256", secret).update(message).digest("hex");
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

export function verifyProviderAuth(
  provider: TriggerProvider,
  secret: string,
  ctx: AuthContext,
): boolean {
  if (!verifyHmac(provider, secret, ctx)) return false;
  if (!verifyToken(provider, secret, ctx)) return false;
  return true;
}

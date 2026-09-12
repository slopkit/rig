/**
 * Mustache wrapper for trigger templates (HMAC messages, respond bodies,
 * prompt files).
 *
 * The render context exposes `payload` (parsed JSON body, or null), `headers`
 * (lowercased header name → value), `query` (URLSearchParams, also exposed as
 * a plain record for `{{query.key}}`), and `body` (raw request body string).
 *
 * Vendor-blind: only the catalog decides what to render.
 */
import Mustache from "mustache";

export type RenderContext = {
  payload: unknown;
  headers: Record<string, string>;
  query: URLSearchParams;
  body: string;
};

/** Convert a `URLSearchParams` into a plain string→string record for Mustache. */
function queryRecord(query: URLSearchParams): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of query) out[k] = v;
  return out;
}

export function renderTemplate(template: string, ctx: RenderContext): string {
  return Mustache.render(
    template,
    {
      payload: ctx.payload ?? {},
      headers: ctx.headers,
      query: queryRecord(ctx.query),
      body: ctx.body,
    },
    {},
    // These templates render prompts, HMAC messages and JSON response bodies —
    // never HTML. Slack mention text (`<@U1>`, `&`, quotes) has to survive.
    { escape: (value: unknown) => String(value) },
  );
}

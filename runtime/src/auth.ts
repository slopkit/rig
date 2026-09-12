import { timingSafeEqual } from "node:crypto";

/** Constant-time compare for bearer tokens (avoids early-exit length leaks when equal length). */
export function tokensEqual(a: string, b: string): boolean {
  const aBuf = Buffer.from(a);
  const bBuf = Buffer.from(b);
  if (aBuf.length !== bBuf.length) {
    // Still run a compare against a padded buffer so timing does not short-circuit on length alone.
    const pad = Buffer.alloc(aBuf.length);
    timingSafeEqual(aBuf, pad);
    return false;
  }
  return timingSafeEqual(aBuf, bBuf);
}

export function requireBearer(req: Request, expectedToken: string): Response | null {
  const header = req.headers.get("authorization") || "";
  const match = /^Bearer\s+(.+)$/i.exec(header);
  const token = match?.[1]?.trim();
  if (!expectedToken) {
    return new Response(JSON.stringify({ error: "server misconfigured: missing RIG_RUNTIME_TOKEN" }), {
      status: 500,
      headers: { "content-type": "application/json" },
    });
  }
  if (!token || !tokensEqual(token, expectedToken)) {
    return new Response(JSON.stringify({ error: "unauthorized" }), {
      status: 401,
      headers: { "content-type": "application/json" },
    });
  }
  return null;
}

/** Bearer header or ?access_token= / ?token= (WebSocket upgrades). */
export function extractAccessToken(req: Request, url: URL): string | undefined {
  const header = req.headers.get("authorization") || "";
  const match = /^Bearer\s+(.+)$/i.exec(header);
  if (match?.[1]) return match[1].trim();
  const q = url.searchParams.get("access_token") || url.searchParams.get("token");
  return q?.trim() || undefined;
}

/** Elysia beforeHandle helper — returns error body or undefined. */
export function bearerGuard(
  request: Request,
  expectedToken: string,
  set: { status: number },
): { error: string } | undefined {
  const unauthorized = requireBearer(request, expectedToken);
  if (!unauthorized) return undefined;
  set.status = unauthorized.status;
  return {
    error:
      unauthorized.status === 500
        ? "server misconfigured: missing RIG_RUNTIME_TOKEN"
        : "unauthorized",
  };
}

/** Compare access_token query/header to expected (WebSocket path). */
export function accessTokenOk(token: string | undefined, expected: string): boolean {
  if (!expected || !token) return false;
  return tokensEqual(token, expected);
}

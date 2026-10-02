import type { SessionStore } from "../sessions.ts";
import { accessTokenOk, extractAccessToken } from "../auth.ts";
import { readCookie, TOKEN_COOKIE } from "../web/token-cookie.ts";

/** Authorize a WebSocket upgrade for a session by id or name. */
export function authorizeSessionUpgrade(
  request: Request,
  sessionId: string,
  token: string,
  store: SessionStore,
  set: { status: number },
): { error: string } | undefined {
  const url = new URL(request.url);
  const presented =
    extractAccessToken(request, url) ??
    readCookie(request.headers.get("cookie"), TOKEN_COOKIE);
  if (!accessTokenOk(presented, token)) {
    set.status = 401;
    return { error: "unauthorized" };
  }
  const session = store.get(sessionId) ?? store.getByName(sessionId);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  return undefined;
}

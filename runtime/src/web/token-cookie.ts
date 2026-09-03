export const TOKEN_COOKIE = "rig-runtime-token";

/** Read a named cookie from a Cookie header. */
export function readCookie(
  header: string | null | undefined,
  name: string,
): string | undefined {
  if (!header) return undefined;
  for (const part of header.split(";")) {
    const idx = part.indexOf("=");
    if (idx < 0) continue;
    const key = part.slice(0, idx).trim();
    if (key !== name) continue;
    const raw = part.slice(idx + 1).trim();
    if (!raw) return undefined;
    try {
      return decodeURIComponent(raw);
    } catch {
      return raw;
    }
  }
  return undefined;
}

/** HttpOnly Set-Cookie for the page API token. Empty token clears the cookie. */
export function tokenCookieHeader(token: string, secure = false): string {
  const flags = ["Path=/", "HttpOnly", "SameSite=Lax"];
  if (secure) flags.push("Secure");
  if (!token) {
    return `${TOKEN_COOKIE}=; ${flags.join("; ")}; Max-Age=0`;
  }
  return `${TOKEN_COOKIE}=${encodeURIComponent(token)}; ${flags.join("; ")}; Max-Age=31536000`;
}

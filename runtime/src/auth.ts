export function requireBearer(req: Request, expectedToken: string): Response | null {
  const header = req.headers.get("authorization") || "";
  const match = /^Bearer\s+(.+)$/i.exec(header);
  const token = match?.[1]?.trim();
  if (!expectedToken) {
    return new Response(JSON.stringify({ error: "server misconfigured: missing KIT_RUNTIME_TOKEN" }), {
      status: 500,
      headers: { "content-type": "application/json" },
    });
  }
  if (!token || token !== expectedToken) {
    return new Response(JSON.stringify({ error: "unauthorized" }), {
      status: 401,
      headers: { "content-type": "application/json" },
    });
  }
  return null;
}

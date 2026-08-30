/**
 * HTTPS client for kit runtime supervisor.
 */
export type RuntimeSession = {
  id: string;
  name?: string;
  agent: string;
  backend: string;
  status: string;
  attachUrl?: string;
  acpUrl?: string;
  work?: { prompt?: string; event?: unknown };
};

export type RuntimeClientOptions = {
  baseUrl: string;
  token: string;
  /** Dev self-signed certs */
  insecureTls?: boolean;
};

export class RuntimeClient {
  constructor(private opts: RuntimeClientOptions) {}

  private async request(path: string, init: RequestInit = {}): Promise<Response> {
    const headers = new Headers(init.headers);
    headers.set("authorization", `Bearer ${this.opts.token}`);
    if (init.body && !headers.has("content-type")) {
      headers.set("content-type", "application/json");
    }
    return fetch(`${this.opts.baseUrl.replace(/\/$/, "")}${path}`, {
      ...init,
      headers,
      // @ts-expect-error Bun/node tls option
      tls: this.opts.insecureTls ? { rejectUnauthorized: false } : undefined,
    });
  }

  async createSession(input: {
    name?: string;
    agent: string;
    backend?: "nix" | "firecracker";
    work?: { prompt?: string };
  }): Promise<RuntimeSession> {
    const res = await this.request("/v1/sessions", {
      method: "POST",
      body: JSON.stringify(input),
    });
    if (!res.ok) throw new Error(`create session failed: ${res.status} ${await res.text()}`);
    return (await res.json()) as RuntimeSession;
  }

  async getByName(name: string): Promise<RuntimeSession> {
    const res = await this.request(`/v1/sessions/by-name/${encodeURIComponent(name)}`);
    if (!res.ok) throw new Error(`session not found: ${name}`);
    return (await res.json()) as RuntimeSession;
  }

  async get(idOrName: string): Promise<RuntimeSession> {
    const byId = await this.request(`/v1/sessions/${encodeURIComponent(idOrName)}`);
    if (byId.ok) return (await byId.json()) as RuntimeSession;
    return this.getByName(idOrName);
  }

  async list(): Promise<RuntimeSession[]> {
    const res = await this.request("/v1/sessions");
    if (!res.ok) throw new Error(`list sessions failed: ${res.status}`);
    const body = (await res.json()) as { sessions: RuntimeSession[] };
    return body.sessions;
  }

  async attachInfo(idOrName: string): Promise<{
    mode: string;
    status: string;
    sessionId: string;
    name?: string;
    websocketPath: string;
    live?: boolean;
    note?: string;
  }> {
    const session = await this.get(idOrName);
    const path = session.attachUrl ?? `/v1/sessions/${session.id}/attach`;
    const res = await this.request(path);
    if (!res.ok) throw new Error(`attach failed: ${res.status}`);
    return (await res.json()) as {
      mode: string;
      status: string;
      sessionId: string;
      name?: string;
      websocketPath: string;
      live?: boolean;
      note?: string;
    };
  }

  /** Open attach WebSocket URL for a session. */
  attachWsUrl(sessionId: string, websocketPath: string): string {
    const base = this.opts.baseUrl.replace(/^http/i, "ws").replace(/\/$/, "");
    const path = websocketPath.startsWith("/") ? websocketPath : `/${websocketPath}`;
    return `${base}${path}?access_token=${encodeURIComponent(this.opts.token)}`;
  }

  get insecureTls(): boolean {
    return !!this.opts.insecureTls;
  }

  async acp(idOrName: string, rpc: unknown): Promise<unknown> {
    const session = await this.get(idOrName);
    const path = session.acpUrl ?? `/v1/sessions/${session.id}/acp`;
    const res = await this.request(path, { method: "POST", body: JSON.stringify(rpc) });
    if (!res.ok) throw new Error(`acp failed: ${res.status}`);
    return res.json();
  }

  async suspend(idOrName: string): Promise<RuntimeSession> {
    const session = await this.get(idOrName);
    const res = await this.request(`/v1/sessions/${session.id}/suspend`, { method: "POST" });
    if (!res.ok) throw new Error(`suspend failed: ${res.status} ${await res.text()}`);
    return (await res.json()) as RuntimeSession;
  }

  async resume(idOrName: string): Promise<RuntimeSession> {
    const session = await this.get(idOrName);
    const res = await this.request(`/v1/sessions/${session.id}/resume`, { method: "POST" });
    if (!res.ok) throw new Error(`resume failed: ${res.status} ${await res.text()}`);
    return (await res.json()) as RuntimeSession;
  }
}

export function runtimeFromEnv(): RuntimeClient {
  const baseUrl = process.env.KIT_RUNTIME_URL || "https://127.0.0.1:7443";
  const token = process.env.KIT_RUNTIME_TOKEN || "";
  if (!token) {
    throw new Error("KIT_RUNTIME_TOKEN is required to talk to runtime");
  }
  const insecure =
    process.env.KIT_RUNTIME_INSECURE_TLS === "1" ||
    process.env.KIT_RUNTIME_INSECURE_TLS === "true";
  return new RuntimeClient({ baseUrl, token, insecureTls: insecure });
}

import { acpUrl, openAcp, type Acp, type AcpOptions } from "./acp.ts";

export * from "./acp.ts";

export type WorkdirSpec =
  | { kind: "host"; path: string }
  | {
      kind: "clone";
      url: string;
      ref?: string;
      /** Clone depth. `0` fetches the full history; omitted leaves the runtime default (1). */
      depth?: number;
    }
  | { kind: "persistent"; name: string };

export type RuntimeSession = {
  id: string;
  name?: string;
  agent: string;
  status: string;
  backend?: string;
};

export type CreateSessionInput = {
  name?: string;
  agent: string;
  backend?: "nix" | "firecracker";
  work?: { prompt?: string; context?: unknown };
  workdir?: WorkdirSpec;
  /** Create-time session env, forwarded to the session's process. */
  env?: Record<string, string>;
};

export type RuntimeClientOptions = {
  baseUrl: string;
  token: string;
  fetch?: typeof fetch;
};

export type AcpPromptResult = {
  stopReason: string;
  text: string;
};

export type MintSessionTokenInput = {
  scopes?: string[];
  ttlMs?: number;
};

export type SessionToken = {
  token: string;
  sessionId: string;
  scopes: string[];
  expiresAt: number;
};

/** A session's stored updates, while it lives and for a while after. */
export type Transcript = {
  sessionId: string;
  name: string | null;
  agent: string;
  /** The session's. A deleted one is `stopped`. */
  status: string;
  createdAt: string;
  deletedAt: string | null;
  /** `at`: when the runtime received it. `update`: that of a `session/update`. */
  updates: Array<{ at: string; update: { sessionUpdate: string; [key: string]: unknown } }>;
};

export class RuntimeHttpError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export class RuntimeClient {
  readonly baseUrl: string;
  readonly token: string;
  private readonly fetchFn: typeof fetch;

  constructor(opts: RuntimeClientOptions) {
    this.baseUrl = opts.baseUrl.replace(/\/$/, "");
    this.token = opts.token;
    this.fetchFn = opts.fetch ?? fetch;
  }

  static fromEnv(
    env: Record<string, string | undefined>,
    fetchFn?: typeof fetch,
  ): RuntimeClient {
    const baseUrl = env.RIG_RUNTIME_URL ?? "";
    const token = env.RIG_RUNTIME_TOKEN ?? "";
    if (!baseUrl || !token) {
      throw new Error("RIG_RUNTIME_URL and RIG_RUNTIME_TOKEN are required");
    }
    return new RuntimeClient({ baseUrl, token, fetch: fetchFn });
  }

  private async request(path: string, init: RequestInit = {}): Promise<Response> {
    const headers = new Headers(init.headers);
    headers.set("authorization", `Bearer ${this.token}`);
    if (init.body && !headers.has("content-type")) {
      headers.set("content-type", "application/json");
    }
    return this.fetchFn(`${this.baseUrl}${path}`, { ...init, headers });
  }

  /** The JSON at `path`, `null` when there is none. */
  private async find(path: string, what: string): Promise<unknown> {
    const res = await this.request(path);
    if (res.status === 404) return null;
    if (!res.ok) {
      throw new RuntimeHttpError(
        res.status,
        `GET ${what} failed: ${res.status} ${await res.text()}`,
      );
    }
    return res.json();
  }

  async get(id: string): Promise<RuntimeSession | null> {
    const found = await this.find(`/v1/sessions/${encodeURIComponent(id)}`, `session ${id}`);
    return found as RuntimeSession | null;
  }

  async getByName(name: string): Promise<RuntimeSession | null> {
    const path = `/v1/sessions/by-name/${encodeURIComponent(name)}`;
    return (await this.find(path, `session ${name}`)) as RuntimeSession | null;
  }

  /** Needs the administrative token or one the runtime lists for transcripts. */
  async transcript(id: string): Promise<Transcript | null> {
    const found = await this.find(`/v1/transcripts/${encodeURIComponent(id)}`, `transcript ${id}`);
    return found as Transcript | null;
  }

  /** Opens `/v1/acp` with this client's token, to follow and prompt sessions. */
  acp(options: Omit<AcpOptions, "url" | "token">): Promise<Acp> {
    return openAcp({ ...options, url: acpUrl(this.baseUrl), token: this.token });
  }

  async list(): Promise<RuntimeSession[]> {
    const res = await this.request("/v1/sessions");
    if (!res.ok) {
      throw new RuntimeHttpError(
        res.status,
        `list sessions failed: ${res.status} ${await res.text()}`,
      );
    }
    const body = (await res.json()) as { sessions: RuntimeSession[] };
    return body.sessions ?? [];
  }

  async create(input: CreateSessionInput): Promise<RuntimeSession> {
    const res = await this.request("/v1/sessions", {
      method: "POST",
      body: JSON.stringify(input),
    });
    if (!res.ok) {
      throw new RuntimeHttpError(
        res.status,
        `create session failed: ${res.status} ${await res.text()}`,
      );
    }
    return (await res.json()) as RuntimeSession;
  }

  async prompt(session: RuntimeSession, prompt: string): Promise<AcpPromptResult> {
    const res = await this.request(
      `/v1/sessions/${encodeURIComponent(session.id)}/acp`,
      {
        method: "POST",
        body: JSON.stringify({
          jsonrpc: "2.0",
          id: 1,
          method: "session/prompt",
          params: { prompt },
        }),
      },
    );
    if (!res.ok) {
      throw new RuntimeHttpError(
        res.status,
        `session/prompt failed: ${res.status} ${await res.text()}`,
      );
    }
    const body = (await res.json()) as {
      error?: { message?: string };
      result?: {
        stopReason?: string;
        updates?: Array<{
          sessionUpdate?: string;
          content?: { text?: string };
        }>;
      };
    };
    if (body.error) {
      throw new Error(body.error.message ?? "session/prompt failed");
    }
    const text = (body.result?.updates ?? [])
      .filter((update) => update.sessionUpdate === "agent_message_chunk")
      .map((update) =>
        typeof update.content?.text === "string" ? update.content.text : "",
      )
      .join("");
    return {
      stopReason: body.result?.stopReason ?? "end_turn",
      text,
    };
  }

  /**
   * Wake a parked session (`idle` / `archived` / `stopped`) on its existing
   * home, so its harness transcript is kept. Returns the resumed record.
   */
  async resume(idOrName: string): Promise<RuntimeSession> {
    const res = await this.request(
      `/v1/sessions/${encodeURIComponent(idOrName)}/resume`,
      { method: "POST" },
    );
    if (!res.ok) {
      throw new RuntimeHttpError(
        res.status,
        `resume session ${idOrName} failed: ${res.status} ${await res.text()}`,
      );
    }
    return (await res.json()) as RuntimeSession;
  }

  async delete(idOrName: string): Promise<void> {
    const res = await this.request(`/v1/sessions/${encodeURIComponent(idOrName)}`, {
      method: "DELETE",
    });
    if (res.status === 404) return;
    if (!res.ok) {
      throw new RuntimeHttpError(
        res.status,
        `delete session ${idOrName} failed: ${res.status} ${await res.text()}`,
      );
    }
  }

  /**
   * Mint a short-lived, session-scoped bearer token. A caller hands one to a
   * browser so it can open `/v1/acp` for exactly this session without ever
   * seeing the global runtime token.
   */
  async mintSessionToken(
    idOrName: string,
    input: MintSessionTokenInput = {},
  ): Promise<SessionToken> {
    const res = await this.request(
      `/v1/sessions/${encodeURIComponent(idOrName)}/token`,
      { method: "POST", body: JSON.stringify(input) },
    );
    if (!res.ok) {
      throw new RuntimeHttpError(
        res.status,
        `mint session token failed: ${res.status} ${await res.text()}`,
      );
    }
    return (await res.json()) as SessionToken;
  }

  /**
   * Mint a strictly one-time login ticket for the built-in web UI.
   *
   * @deprecated For removal. This serves only the legacy one-time login link
   * (`rig session create` prints it, the hosted UI redeems it into a cookie).
   * Prefer {@link RuntimeClient.mintSessionToken}; remove this when the CLI and
   * hosted UI stop using the login link.
   */
  async createLoginTicket(): Promise<string> {
    const res = await this.request("/v1/login-tickets", { method: "POST" });
    if (!res.ok) {
      throw new RuntimeHttpError(
        res.status,
        `create login ticket failed: ${res.status} ${await res.text()}`,
      );
    }
    const body = (await res.json()) as { token?: unknown };
    if (typeof body.token !== "string" || body.token.length === 0) {
      throw new Error("create login ticket returned no token");
    }
    return body.token;
  }
}

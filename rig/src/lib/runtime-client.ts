/**
 * HTTPS client for the rig runtime.
 */
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { envFirst } from "./env.ts";
import { currentRuntime } from "./runtimes.ts";
import type { TransferState } from "./transfer.ts";
import { defaultConfigDir } from "./xdg.ts";

export { defaultCertDir, defaultConfigDir } from "./xdg.ts";

export type WorkdirSpec =
  | { kind: "host"; path: string }
  | { kind: "clone"; url: string; ref?: string }
  | { kind: "persistent"; name: string };

export type RuntimeSession = {
  id: string;
  name?: string;
  agent: string;
  backend: string;
  status: string;
  progress?: string;
  transfer?: TransferState;
  error?: string;
  attachUrl?: string;
  acpUrl?: string;
  work?: { prompt?: string; event?: unknown };
  workdir?: WorkdirSpec;
  fs?: {
    homeDir: string;
    workdirHostPath: string;
    rootStorePath: string;
  };
};

export type RuntimeClientOptions = {
  baseUrl: string;
  token: string;
  /** Dev self-signed certs */
  insecureTls?: boolean;
};

export type RuntimeConnectFile = {
  url: string;
  token: string;
  insecureTls?: boolean;
  port?: number;
};

/** Path where `rig runtime start` writes connection details for local clients. */
export function runtimeConnectPath(): string {
  const override = envFirst("RIG_RUNTIME_CONNECT", "KIT_RUNTIME_CONNECT");
  if (override) return override;
  return join(defaultConfigDir(), "runtime.json");
}

export function readRuntimeConnectFile(): RuntimeConnectFile | null {
  const path = runtimeConnectPath();
  if (!existsSync(path)) return null;
  try {
    return JSON.parse(readFileSync(path, "utf8")) as RuntimeConnectFile;
  } catch {
    return null;
  }
}

function isLocalHost(hostname: string): boolean {
  return (
    hostname === "127.0.0.1" ||
    hostname === "localhost" ||
    hostname === "::1" ||
    hostname === "[::1]"
  );
}

/** True when a runtime URL points at this machine (auto-start is allowed). */
export function isLocalRuntimeUrl(url: string): boolean {
  try {
    return isLocalHost(new URL(url).hostname);
  } catch {
    return true;
  }
}

export class RuntimeClient {
  readonly baseUrl: string;
  readonly token: string;
  readonly insecureTls: boolean;

  constructor(private opts: RuntimeClientOptions) {
    this.baseUrl = opts.baseUrl;
    this.token = opts.token;
    this.insecureTls = !!opts.insecureTls;
  }

  private async request(path: string, init: RequestInit = {}): Promise<Response> {
    const headers = new Headers(init.headers);
    headers.set("authorization", `Bearer ${this.opts.token}`);
    if (init.body && !headers.has("content-type")) {
      headers.set("content-type", "application/json");
    }
    const url = `${this.opts.baseUrl.replace(/\/$/, "")}${path}`;
    try {
      return await fetch(url, {
        ...init,
        headers,
        ...(init.signal ? { signal: init.signal } : {}),
        // Bun: accept local self-signed certs from `rig runtime start`
        // @ts-expect-error Bun tls option
        ...(this.opts.insecureTls && url.startsWith("https:")
          ? { tls: { rejectUnauthorized: false } }
          : {}),
      });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      if (/SELF_SIGNED|self.?signed|CERT|certificate/i.test(msg)) {
        throw new Error(
          `${msg}\nhint: local runtime uses a self-signed cert — this client should set insecure TLS automatically for localhost. ` +
            `Try: export RIG_RUNTIME_INSECURE_TLS=1`,
        );
      }
      if (/ECONNREFUSED|Failed to connect|Unable to connect|fetch failed/i.test(msg)) {
        throw new Error(
          `${msg}\nhint: is runtime up? Run \`rig runtime start\` in another terminal.`,
        );
      }
      throw e;
    }
  }

  async waitForSession(
    idOrName: string,
    opts: { timeoutMs?: number; onProgress?: (session: RuntimeSession) => void } = {},
  ): Promise<RuntimeSession> {
    const timeoutMs = opts.timeoutMs ?? 15 * 60 * 1000;
    const start = Date.now();
    let last = "";
    while (Date.now() - start < timeoutMs) {
      const session = await this.get(idOrName);
      const line = session.transfer
        ? JSON.stringify(session.transfer)
        : (session.progress ?? session.status);
      if (line !== last) {
        opts.onProgress?.(session);
        last = line;
      }
      if (session.status !== "creating") return session;
      await Bun.sleep(1000);
    }
    throw new Error(`session ${idOrName} still creating after ${timeoutMs}ms`);
  }

  async createSession(input: {
    name?: string;
    image?: string;
    agent: string;
    backend?: "nix" | "firecracker";
    work?: { prompt?: string };
    workdir?: WorkdirSpec;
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
    if (!res.ok) throw new Error(`list sessions failed: ${res.status} ${await res.text()}`);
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

  async shellInfo(idOrName: string): Promise<{
    mode: string;
    status: string;
    sessionId: string;
    name?: string;
    websocketPath: string;
    live?: boolean;
    note?: string;
  }> {
    const session = await this.get(idOrName);
    const path = `/v1/sessions/${session.id}/shell`;
    const res = await this.request(path);
    if (!res.ok) throw new Error(`shell failed: ${res.status}`);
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
  attachWsUrl(
    sessionId: string,
    websocketPath: string,
    extraQuery: Record<string, string> = {},
  ): string {
    const base = this.opts.baseUrl.replace(/^http/i, "ws").replace(/\/$/, "");
    const path = websocketPath.startsWith("/") ? websocketPath : `/${websocketPath}`;
    const query = new URLSearchParams({
      access_token: this.opts.token,
      ...extraQuery,
    });
    return `${base}${path}?${query.toString()}`;
  }

  async acp(idOrName: string, rpc: unknown): Promise<unknown> {
    const session = await this.get(idOrName);
    const path = session.acpUrl ?? `/v1/sessions/${session.id}/acp`;
    const res = await this.request(path, { method: "POST", body: JSON.stringify(rpc) });
    if (!res.ok) throw new Error(`acp failed: ${res.status}`);
    return res.json();
  }

  async createLoginTicket(): Promise<string | undefined> {
    const res = await this.request("/v1/login-tickets", { method: "POST" });
    if (!res.ok) return undefined;
    const body = (await res.json()) as { token?: unknown };
    return typeof body.token === "string" && body.token.length > 0
      ? body.token
      : undefined;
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

/**
 * Resolve runtime connection:
 *   1. env (RIG_RUNTIME_* / KIT_RUNTIME_*)
 *   2. current entry in `$XDG_CONFIG_HOME/rig/runtimes.json`
 *   3. `$XDG_CONFIG_HOME/rig/runtime.json` from `rig runtime start`
 *   4. localhost defaults (url + token=dev + insecure TLS)
 */
export function runtimeFromEnv(): RuntimeClient {
  const file = readRuntimeConnectFile();
  const saved = currentRuntime();
  const baseUrl =
    envFirst("RIG_RUNTIME_URL", "KIT_RUNTIME_URL") ||
    saved?.url ||
    file?.url ||
    "https://127.0.0.1:7443";
  const token =
    envFirst("RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN") ||
    saved?.token ||
    file?.token ||
    "dev";

  let host = "";
  try {
    host = new URL(baseUrl).hostname;
  } catch {
    host = "";
  }
  const local = isLocalHost(host);

  const insecureExplicit =
    envFirst("RIG_RUNTIME_INSECURE_TLS", "KIT_RUNTIME_INSECURE_TLS") === "1" ||
    envFirst("RIG_RUNTIME_INSECURE_TLS", "KIT_RUNTIME_INSECURE_TLS") === "true" ||
    file?.insecureTls === true;
  const insecureOff =
    envFirst("RIG_RUNTIME_INSECURE_TLS", "KIT_RUNTIME_INSECURE_TLS") === "0" ||
    envFirst("RIG_RUNTIME_INSECURE_TLS", "KIT_RUNTIME_INSECURE_TLS") === "false";
  const insecureTls = insecureOff ? false : insecureExplicit || local;

  return new RuntimeClient({ baseUrl, token, insecureTls });
}

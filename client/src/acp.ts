/**
 * Agent sessions over a runtime's `/v1/acp` WebSocket, in a browser or in Node.
 * This file imports nothing, so a page without a build step can load it as it
 * is. The messages are described in rig's `docs/architecture/acp.md`.
 */

export type AcpMessage = {
  jsonrpc?: string;
  id?: number | string | null;
  method?: string;
  params?: any;
  result?: any;
  error?: { code?: number; message?: string; data?: unknown };
};

export type AcpOptions = {
  /** `wss://…/v1/acp`, see {@link acpUrl}. */
  url: string;
  /** Without one the browser's cookie for the runtime decides. */
  token?: string;
  /** Who is calling. */
  client: { name: string; version: string };
  /** Every notification: `session/update`, `_rig/turn`, `_rig/git_status`, … */
  onNotification?: (message: AcpMessage) => void;
  /** Returns the result of a request of the runtime. `undefined` refuses it, as does leaving this out. */
  onRequest?: (message: AcpMessage) => unknown;
  /** The connection ended after it was open, and not by {@link Acp.close}. */
  onClose?: () => void;
  /** Until the runtime has answered the first message. 30 seconds unless set. */
  timeoutMs?: number;
  WebSocketImpl?: typeof WebSocket;
};

/** The runtime answered a request with an error. */
export class AcpError extends Error {
  readonly code: number | undefined;
  constructor(error: NonNullable<AcpMessage["error"]>) {
    super(error.message ?? "the runtime gave no reason");
    this.code = error.code;
  }
}

/** The `/v1/acp` address of a runtime's base URL. */
export function acpUrl(baseUrl: string): string {
  return `${baseUrl.replace(/\/$/, "").replace(/^http/, "ws")}/v1/acp`;
}

type Waiter = { resolve: (result: any) => void; reject: (error: Error) => void };

/** An open connection, from {@link openAcp}. */
export class Acp {
  private readonly socket: WebSocket;
  private readonly options: AcpOptions;
  private readonly waiting = new Map<number, Waiter>();
  private lastId = 0;
  private ended = false;

  /** @internal */
  constructor(socket: WebSocket, options: AcpOptions) {
    this.socket = socket;
    this.options = options;
    socket.addEventListener("message", (event) => this.receive(String(event.data)));
  }

  /** Sends a request. Resolves to its result, rejects with an {@link AcpError}. */
  call(method: string, params: unknown = {}): Promise<any> {
    if (this.ended) return Promise.reject(new Error("the ACP connection is closed"));
    const id = ++this.lastId;
    return new Promise((resolve, reject) => {
      this.waiting.set(id, { resolve, reject });
      this.send({ id, method, params });
    });
  }

  notify(method: string, params: unknown): void {
    this.send({ method, params });
  }

  /**
   * Sends what a session has said so far to `onNotification`, and goes on with
   * what it says next. With `after` only the updates behind that position come,
   * each with its own in `params._meta.position`. `resume: false` does not
   * start a stopped session.
   */
  load(sessionId: string, options: { after?: number; resume?: boolean } = {}): Promise<any> {
    return this.call("session/load", {
      sessionId,
      cwd: "/home/agent/workdir",
      mcpServers: [],
      _meta: { rig: options },
    });
  }

  /** Runs one turn. */
  async prompt(sessionId: string, text: string): Promise<{ stopReason: string; turnId?: string }> {
    const result = await this.call("session/prompt", { sessionId, prompt: [{ type: "text", text }] });
    return { stopReason: result?.stopReason ?? "end_turn", turnId: result?._meta?.turnId };
  }

  /** Stops the turn this connection asked for. */
  cancel(sessionId: string): void {
    this.notify("session/cancel", { sessionId });
  }

  close(): void {
    this.end(new Error("the ACP connection is closed"));
    this.socket.close();
  }

  /** @internal Fails what still waits. False when it had ended before. */
  end(error: Error): boolean {
    if (this.ended) return false;
    this.ended = true;
    for (const waiter of this.waiting.values()) waiter.reject(error);
    this.waiting.clear();
    return true;
  }

  private send(message: AcpMessage): void {
    this.socket.send(JSON.stringify({ jsonrpc: "2.0", ...message }));
  }

  private receive(text: string): void {
    if (this.ended) return;
    let message: AcpMessage;
    try {
      message = JSON.parse(text);
    } catch {
      return;
    }
    if (message.method === undefined) {
      const waiter = this.waiting.get(message.id as number);
      if (!waiter) return;
      this.waiting.delete(message.id as number);
      if (message.error) waiter.reject(new AcpError(message.error));
      else waiter.resolve(message.result);
    } else if (message.id === undefined || message.id === null) {
      this.options.onNotification?.(message);
    } else {
      const result = this.options.onRequest?.(message);
      const refusal = { code: -32601, message: "not supported" };
      this.send({ id: message.id, ...(result === undefined ? { error: refusal } : { result }) });
    }
  }
}

/** Connects and introduces the caller. */
export function openAcp(options: AcpOptions): Promise<Acp> {
  const Impl = options.WebSocketImpl ?? WebSocket;
  // The token goes into the first message: a header is out of reach in a
  // browser, and a subprotocol cannot hold every token.
  const socket = new Impl(options.url, options.token ? ["rig.acp.first-message"] : []);
  const acp = new Acp(socket, options);
  return new Promise((resolve, reject) => {
    let open = false;
    const fail = (error: Error) => {
      clearTimeout(timer);
      const first = acp.end(error);
      if (open && first) options.onClose?.();
      socket.close();
      reject(error);
    };
    const timer = setTimeout(
      () => fail(new Error("the runtime did not answer in time")),
      options.timeoutMs ?? 30_000,
    );
    socket.addEventListener("error", () => fail(new Error("cannot connect to the runtime")));
    socket.addEventListener("close", () => fail(new Error("the runtime closed the ACP connection")));
    socket.addEventListener("open", () => {
      const introduction = {
        protocolVersion: 1,
        clientInfo: options.client,
        clientCapabilities: {},
        ...(options.token ? { _meta: { sessionToken: options.token } } : {}),
      };
      acp.call("initialize", introduction).then(() => {
        clearTimeout(timer);
        open = true;
        resolve(acp);
      }, fail);
    });
  });
}

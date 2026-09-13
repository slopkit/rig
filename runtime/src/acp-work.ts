import { RUNTIME_VERSION } from "./version.ts";

export type AcpPermissionOption = {
  optionId: string;
  name?: string;
  kind?: string;
};

export function selectPermissionOption(
  options: AcpPermissionOption[],
): AcpPermissionOption | undefined {
  return (
    options.find(
      (option) => option.kind === "allow_once" || option.kind === "allow_always",
    ) ??
    options.find(
      (option) => option.kind === "reject_once" || option.kind === "reject_always",
    )
  );
}

export type AcpWorkIo = {
  stdin: { write: (data: Uint8Array) => void; end?: () => void };
  stdout: ReadableStream<Uint8Array> | AsyncIterable<Uint8Array>;
};

export type AcpWorkResult = {
  code: number;
  stopReason: "end_turn" | "error";
  output: string;
  updates?: unknown[];
  streamedUpdates?: boolean;
};

export type AcpWorkClient = {
  sessionId: string;
  prompt: (
    message: string,
    opts?: {
      onUpdate?: (update: unknown) => void;
      timeoutMs?: number;
    },
  ) => Promise<AcpWorkResult>;
  close: () => void;
};

type RpcMessage = {
  jsonrpc: "2.0";
  id?: number | string | null;
  method?: string;
  params?: any;
  result?: any;
  error?: { code: number; message: string; data?: unknown };
};

type Pending = {
  resolve: (message: RpcMessage) => void;
  reject: (error: Error) => void;
};

const DEFAULT_HANDSHAKE_TIMEOUT_MS = 30_000;

export async function connectAcpWork(
  io: AcpWorkIo,
  opts?: { handshakeTimeoutMs?: number },
): Promise<AcpWorkClient> {
  let nextId = 1;
  let closed = false;
  let sessionId: string | undefined;
  let readerError: Error | undefined;
  const pending = new Map<number | string, Pending>();
  const permissionIds = new Set<number | string>();
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  const updatesByPrompt = new Map<number | string, {
    updates: unknown[];
    onUpdate?: (update: unknown) => void;
  }>();

  const send = (message: RpcMessage): void => {
    if (closed) return;
    io.stdin.write(encoder.encode(`${JSON.stringify(message)}\n`));
  };

  const failPending = (error: Error): void => {
    readerError = error;
    for (const request of pending.values()) request.reject(error);
    pending.clear();
  };

  const dispatch = (message: RpcMessage): void => {
    if (message.method) {
      if (message.method === "session/update") {
        const update = message.params?.update;
        const prompt = [...updatesByPrompt.values()].at(-1);
        if (prompt && update !== undefined) {
          prompt.updates.push(update);
          prompt.onUpdate?.(update);
        }
        return;
      }
      if (message.method === "session/request_permission" && message.id != null) {
        const options = Array.isArray(message.params?.options)
          ? (message.params.options as AcpPermissionOption[])
          : [];
        const selected = selectPermissionOption(options);
        permissionIds.add(message.id);
        send({
          jsonrpc: "2.0",
          id: message.id,
          result: {
            outcome: selected
              ? { outcome: "selected", optionId: selected.optionId }
              : { outcome: "cancelled" },
          },
        });
        permissionIds.delete(message.id);
        return;
      }
      if (message.id != null) {
        send({
          jsonrpc: "2.0",
          id: message.id,
          error: { code: -32601, message: "Method not found" },
        });
      }
      return;
    }
    if (message.id != null) {
      const request = pending.get(message.id);
      if (request) {
        pending.delete(message.id);
        request.resolve(message);
      }
    }
  };

  const readLoop = async (): Promise<void> => {
    let buffer = "";
    try {
      const chunks =
        Symbol.asyncIterator in io.stdout
          ? io.stdout as AsyncIterable<Uint8Array>
          : readableChunks(io.stdout as ReadableStream<Uint8Array>);
      for await (const chunk of chunks) {
        buffer += decoder.decode(chunk, { stream: true });
        let newline = buffer.indexOf("\n");
        while (newline >= 0) {
          const line = buffer.slice(0, newline);
          buffer = buffer.slice(newline + 1);
          newline = buffer.indexOf("\n");
          if (line.trim()) dispatch(JSON.parse(line) as RpcMessage);
        }
      }
      if (!closed) failPending(new Error("ACP peer closed stdout"));
    } catch (error) {
      if (!closed) failPending(error instanceof Error ? error : new Error(String(error)));
    }
  };
  void readLoop();

  const request = (method: string, params: unknown): {
    id: number;
    promise: Promise<RpcMessage>;
  } => {
    const id = nextId++;
    const promise = new Promise<RpcMessage>((resolve, reject) => {
      if (readerError) {
        reject(readerError);
        return;
      }
      pending.set(id, { resolve, reject });
      send({ jsonrpc: "2.0", id, method, params });
    });
    return { id, promise };
  };

  const withTimeout = async <T>(
    promise: Promise<T>,
    timeoutMs: number,
    onTimeout: () => void,
  ): Promise<T> => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([
        promise,
        new Promise<T>((_, reject) => {
          timer = setTimeout(() => {
            onTimeout();
            reject(new Error("ACP request timeout"));
          }, timeoutMs);
        }),
      ]);
    } finally {
      if (timer) clearTimeout(timer);
    }
  };

  const shutdown = (): void => {
    if (closed) return;
    closed = true;
    for (const request of pending.values()) request.reject(new Error("ACP client closed"));
    pending.clear();
    io.stdin.end?.();
  };

  try {
    const initializeRequest = request("initialize", {
      protocolVersion: 1,
      clientInfo: { name: "rig-runtime", version: RUNTIME_VERSION },
    });
    const initialize = await withTimeout(
      initializeRequest.promise,
      opts?.handshakeTimeoutMs ?? DEFAULT_HANDSHAKE_TIMEOUT_MS,
      () => pending.delete(initializeRequest.id),
    );
    if (initialize.error || initialize.result?.protocolVersion !== 1) {
      throw new Error(initialize.error?.message ?? "ACP initialize failed");
    }
    const sessionRequest = request("session/new", {
      cwd: "/home/agent/workdir",
      mcpServers: [],
    });
    const created = await withTimeout(
      sessionRequest.promise,
      opts?.handshakeTimeoutMs ?? DEFAULT_HANDSHAKE_TIMEOUT_MS,
      () => pending.delete(sessionRequest.id),
    );
    if (created.error || typeof created.result?.sessionId !== "string") {
      throw new Error(created.error?.message ?? "ACP session/new failed");
    }
    sessionId = created.result.sessionId;
  } catch (error) {
    shutdown();
    throw error;
  }

  return {
    get sessionId() {
      return sessionId!;
    },
    async prompt(message, promptOpts = {}): Promise<AcpWorkResult> {
      const id = nextId++;
      const updates: unknown[] = [];
      let timeoutTimer: ReturnType<typeof setTimeout> | undefined;
      updatesByPrompt.set(id, { updates, onUpdate: promptOpts.onUpdate });
      const promptRequest = new Promise<RpcMessage>((resolve, reject) => {
        if (readerError) reject(readerError);
        else pending.set(id, { resolve, reject });
      });
      send({
        jsonrpc: "2.0",
        id,
        method: "session/prompt",
        params: {
          sessionId: sessionId!,
          prompt: [{ type: "text", text: message }],
        },
      });
      try {
        const response = await (promptOpts.timeoutMs === undefined
          ? promptRequest
          : Promise.race([
              promptRequest,
              new Promise<RpcMessage>((resolve) =>
                (timeoutTimer = setTimeout(() => {
                  for (const permissionId of permissionIds) {
                    send({
                      jsonrpc: "2.0",
                      id: permissionId,
                      result: { outcome: { outcome: "cancelled" } },
                    });
                  }
                  send({
                    jsonrpc: "2.0",
                    method: "session/cancel",
                    params: { sessionId: sessionId! },
                  });
                  resolve({
                    jsonrpc: "2.0",
                    id,
                    result: { stopReason: "error", timeout: true },
                  });
                }, promptOpts.timeoutMs)),
              ),
            ]));
        if (response.error || response.result?.timeout) {
          return { code: 1, stopReason: "error", output: response.result?.timeout ? "acp work timeout" : response.error?.message ?? "ACP prompt failed", streamedUpdates: true, updates };
        }
        if (response.result?.stopReason !== "end_turn") {
          return { code: 1, stopReason: "error", output: "", streamedUpdates: true, updates };
        }
        return {
          code: 0,
          stopReason: "end_turn",
          output: collectMessageText(updates),
          streamedUpdates: true,
          updates,
        };
      } catch (error) {
        return { code: 1, stopReason: "error", output: error instanceof Error ? error.message : String(error), streamedUpdates: true, updates };
      } finally {
        if (timeoutTimer) clearTimeout(timeoutTimer);
        permissionIds.clear();
        pending.delete(id);
        updatesByPrompt.delete(id);
      }
    },
    close() {
      shutdown();
    },
  };
}

async function* readableChunks(
  stream: ReadableStream<Uint8Array>,
): AsyncIterable<Uint8Array> {
  const reader = stream.getReader();
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) return;
      yield value;
    }
  } finally {
    reader.releaseLock();
  }
}

function collectMessageText(updates: unknown[]): string {
  return updates
    .filter(
      (update): update is { sessionUpdate?: unknown; content?: { type?: unknown; text?: unknown } } =>
        !!update &&
        typeof update === "object" &&
        (update as any).sessionUpdate === "agent_message_chunk",
    )
    .map((update) => (update.content?.type === "text" ? String(update.content.text ?? "") : ""))
    .join("");
}

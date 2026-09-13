import type { AcpWorkIo } from "../src/acp-work.ts";
import { expect } from "bun:test";

type JsonRpcMessage = {
  jsonrpc: "2.0";
  id?: number | string | null;
  method?: string;
  params?: any;
  result?: any;
  error?: any;
};

type FakeOptions = {
  onPrompt?: (
    send: (message: JsonRpcMessage) => void,
    respond: (message: JsonRpcMessage) => void,
  ) => void;
  hangPrompt?: boolean;
  hangInitialize?: boolean;
  promptResult?: unknown;
};

export function fakeAcpPeer(options: FakeOptions = {}) {
  const clientToAgent = new TransformStream<Uint8Array, Uint8Array>();
  const agentToClient = new TransformStream<Uint8Array, Uint8Array>();
  const decoder = new TextDecoder();
  const encoder = new TextEncoder();
  const peerWriter = agentToClient.writable.getWriter();
  const clientWriter = clientToAgent.writable.getWriter();
  const methods: string[] = [];
  const errors: JsonRpcMessage[] = [];
  const permissionResults: JsonRpcMessage[] = [];
  let permissionOutcome: unknown;
  let promptId: number | string | null | undefined;
  let ended = false;

  const send = (message: JsonRpcMessage) => {
    void peerWriter.write(encoder.encode(`${JSON.stringify(message)}\n`));
  };
  const respond = (message: JsonRpcMessage) => send(message);

  void (async () => {
    const reader = clientToAgent.readable.getReader();
    let buffer = "";
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let newline = buffer.indexOf("\n");
      while (newline >= 0) {
        const line = buffer.slice(0, newline);
        buffer = buffer.slice(newline + 1);
        newline = buffer.indexOf("\n");
        if (!line) continue;
        const message = JSON.parse(line) as JsonRpcMessage;
        if (message.method) methods.push(message.method);
        if (message.error) errors.push(message);
        if (message.method === "initialize" && message.id !== undefined) {
          expectParams(message.params, {
            protocolVersion: 1,
          });
          if (message.params?.clientInfo?.name !== "rig-runtime") {
            throw new Error(`unexpected clientInfo.name: ${JSON.stringify(message.params)}`);
          }
          if (
            typeof message.params?.clientInfo?.version !== "string" ||
            message.params.clientInfo.version.length === 0
          ) {
            throw new Error(`unexpected clientInfo.version: ${JSON.stringify(message.params)}`);
          }
          if (
            message.params?.clientCapabilities?.fs !== undefined ||
            message.params?.clientCapabilities?.terminal !== undefined
          ) {
            throw new Error("initialize must omit clientCapabilities.fs and terminal");
          }
          if (!options.hangInitialize) {
            send({ jsonrpc: "2.0", id: message.id, result: { protocolVersion: 1 } });
          }
        } else if (message.method === "session/new" && message.id !== undefined) {
          expectParams(message.params, { cwd: "/home/agent/workdir", mcpServers: [] });
          send({ jsonrpc: "2.0", id: message.id, result: { sessionId: "ses_test" } });
        } else if (message.method === "session/prompt" && message.id !== undefined) {
          promptId = message.id;
          options.onPrompt?.(send, respond);
          if (!options.hangPrompt) {
            const promptResult = options.promptResult ?? { stopReason: "end_turn" };
            send({
              jsonrpc: "2.0",
              id: message.id,
              ...(promptResult &&
              typeof promptResult === "object" &&
              "error" in promptResult
                ? { error: (promptResult as { error: unknown }).error }
                : { result: promptResult }),
            });
          }
        } else if (message.method === "session/cancel") {
          // Notification, intentionally no response.
        } else if (message.result?.outcome) {
          permissionOutcome = message.result;
          permissionResults.push(message);
        }
      }
    }
  })();

  return {
    clientIo: {
      stdin: {
        write(data: Uint8Array) {
          void clientWriter.write(data);
        },
        end() {
          ended = true;
          void clientWriter.close();
        },
      },
      stdout: agentToClient.readable,
    } satisfies AcpWorkIo,
    methods,
    errors,
    permissionResults,
    get permissionOutcome() {
      return permissionOutcome;
    },
    get promptId() {
      return promptId;
    },
    get ended() {
      return ended;
    },
  };
}

function expectParams(actual: any, expected: any): void {
  for (const [key, value] of Object.entries(expected)) {
    if (JSON.stringify(actual?.[key]) !== JSON.stringify(value)) {
      throw new Error(`unexpected ${key}: ${JSON.stringify(actual)}`);
    }
  }
}

/**
 * Minimal ACP (Agent Client Protocol) JSON-RPC bridge for the rig runtime.
 * Full remote ACP transport is still evolving; this runtime endpoint
 * accepts JSON-RPC over HTTPS so editors/CI can talk to a session.
 *
 * @see docs/superpowers/research/2026-08-30-agent-streaming-protocols.md
 */
import { JSONRPCServer, JSONRPCErrorCode } from "json-rpc-2.0";
import type { SessionRecord } from "./backends/types.ts";
import { runSessionHarness, type HarnessRunResult } from "./harness-runner.ts";
import { enqueueSessionTurn } from "./session-turn.ts";
import { jsonRpcRequestSchema } from "./schemas.ts";
import {
  formatAcpUpdateForLog,
  getSessionLogStore,
  type SessionLogStore,
} from "./session-logs.ts";
import { sessionPartFromAcp } from "./session-part.ts";

export type RunHarnessFn = (
  session: SessionRecord,
  work: { prompt?: string; event?: unknown } | undefined,
  deps?: { onUpdate?: (update: unknown) => void },
) => Promise<HarnessRunResult>;

export type JsonRpcRequest = {
  jsonrpc: "2.0";
  id?: string | number | null;
  method: string;
  params?: unknown;
};

export type JsonRpcResponse = {
  jsonrpc: "2.0";
  id?: string | number | null;
  result?: unknown;
  error?: { code: number; message: string; data?: unknown };
};

export type AcpUpdate = {
  sessionId: string;
  update: unknown;
  at: string;
};

export type AcpUpdateNotification = {
  jsonrpc: "2.0";
  method: "session/update";
  params: { sessionId: string; update: unknown };
};

export function sessionUpdateNotification(
  sessionId: string,
  update: unknown,
): AcpUpdateNotification {
  return {
    jsonrpc: "2.0",
    method: "session/update",
    params: { sessionId, update },
  };
}

export type AcpBridge = {
  drainUpdates(sessionId: string): AcpUpdate[];
  pushUpdate(sessionId: string, update: unknown): void;
  transcript(sessionId: string): AcpUpdate[];
  subscribe(sessionId: string, listener: (update: unknown) => void): () => void;
};

type AcpBridgeInternal = AcpBridge & { _workReplayed: Set<string> };

/** Process-wide bridge used by backends that record create-time turns. */
let sharedBridge: AcpBridge | null = null;

export function getAcpBridge(): AcpBridge {
  if (!sharedBridge) sharedBridge = createAcpBridge();
  return sharedBridge;
}

export function setAcpBridge(bridge: AcpBridge): void {
  sharedBridge = bridge;
}

/**
 * Record a completed prompt/output turn (create-time harness or external run).
 * Marks the session so session/load does not inject the stub "ready" replay.
 */
export function beginSessionTurn(
  bridge: AcpBridge,
  sessionId: string,
  prompt: string,
): void {
  bridge.pushUpdate(sessionId, {
    sessionUpdate: "user_message_chunk",
    content: { type: "text", text: prompt },
  });
}

export function completeSessionTurn(
  bridge: AcpBridge,
  sessionId: string,
  output: string,
  updates?: unknown[],
  opts?: { streamedUpdates?: boolean },
): void {
  if (!opts?.streamedUpdates) {
    pushWorkUpdates(bridge, sessionId, output, updates);
  }
  (bridge as AcpBridgeInternal)._workReplayed.add(sessionId);
}

export function recordSessionTurn(
  bridge: AcpBridge,
  sessionId: string,
  prompt: string,
  output: string,
  updates?: unknown[],
): void {
  beginSessionTurn(bridge, sessionId, prompt);
  completeSessionTurn(bridge, sessionId, output, updates);
}

function pushWorkUpdates(
  bridge: AcpBridge,
  sessionId: string,
  output: string,
  updates?: unknown[],
): void {
  if (Array.isArray(updates) && updates.length > 0) {
    for (const update of updates) {
      if (update !== undefined) bridge.pushUpdate(sessionId, update);
    }
    return;
  }
  bridge.pushUpdate(sessionId, {
    sessionUpdate: "agent_message_chunk",
    content: { type: "text", text: output || "(empty)" },
  });
}

export function createAcpBridge(opts?: { logs?: SessionLogStore }): AcpBridge {
  const logs = opts?.logs ?? getSessionLogStore();
  const pending = new Map<string, AcpUpdate[]>();
  const history = new Map<string, AcpUpdate[]>();
  const subscribers = new Map<string, Set<(update: unknown) => void>>();
  const workReplayed = new Set<string>();
  const bridge: AcpBridgeInternal = {
    pushUpdate(sessionId, update) {
      const item: AcpUpdate = {
        sessionId,
        update,
        at: new Date().toISOString(),
      };
      const nextPending = pending.get(sessionId) ?? [];
      nextPending.push(item);
      pending.set(sessionId, nextPending);
      const nextHistory = history.get(sessionId) ?? [];
      nextHistory.push(item);
      history.set(sessionId, nextHistory);
      const part = sessionPartFromAcp(update);
      logs.append(sessionId, {
        stream: "session",
        text: formatAcpUpdateForLog(update),
        at: item.at,
        kind: part.kind,
        ...(part.tool ? { tool: part.tool } : {}),
      });
      const subs = subscribers.get(sessionId);
      if (subs) {
        for (const listener of subs) listener(update);
      }
    },
    drainUpdates(sessionId) {
      const list = pending.get(sessionId) ?? [];
      pending.set(sessionId, []);
      return list;
    },
    transcript(sessionId) {
      return history.get(sessionId) ?? [];
    },
    subscribe(sessionId, listener) {
      let set = subscribers.get(sessionId);
      if (!set) {
        set = new Set();
        subscribers.set(sessionId, set);
      }
      set.add(listener);
      return () => {
        set!.delete(listener);
        if (set!.size === 0) {
          subscribers.delete(sessionId);
        }
      };
    },
    _workReplayed: workReplayed,
  };
  if (!sharedBridge) sharedBridge = bridge;
  return bridge;
}

function promptText(params: unknown): string | undefined {
  if (typeof params === "string") return params;
  if (params && typeof params === "object" && "prompt" in params) {
    const prompt = (params as { prompt?: unknown }).prompt;
    if (typeof prompt === "string") return prompt;
    if (Array.isArray(prompt)) {
      return prompt
        .map((p) =>
          p && typeof p === "object" && "text" in p
            ? String((p as { text?: unknown }).text ?? "")
            : String(p),
        )
        .join("");
    }
  }
  return undefined;
}

function createAcpServer(
  bridge: AcpBridgeInternal,
  session: SessionRecord,
  runHarness: RunHarnessFn,
): JSONRPCServer {
  const server = new JSONRPCServer();

  server.addMethod("initialize", async () => ({
    protocolVersion: 1,
    agentCapabilities: {
      loadSession: true,
      promptCapabilities: { image: false, audio: false, embeddedContext: true },
    },
    agentInfo: {
      name: "rig-runtime",
      version: "0.1.0",
      sessionId: session.id,
      agent: session.agent,
      backend: session.backend,
    },
  }));

  const replaySessionWork = () => {
    const already = bridge._workReplayed.has(session.id);
    if (session.work?.prompt && !already) {
      bridge._workReplayed.add(session.id);
      bridge.pushUpdate(session.id, {
        sessionUpdate: "user_message_chunk",
        content: { type: "text", text: session.work.prompt },
      });
      bridge.pushUpdate(session.id, {
        sessionUpdate: "agent_message_chunk",
        content: {
          type: "text",
          text: `[rig-runtime/${session.backend}] session ${session.name ?? session.id} ready for agent '${session.agent}'.`,
        },
      });
    }
  };

  server.addMethod("session/new", async () => {
    replaySessionWork();
    return {
      sessionId: session.id,
      name: session.name,
      agent: session.agent,
      updates: bridge.drainUpdates(session.id).map((u) => u.update),
    };
  });

  server.addMethod("session/load", async () => {
    replaySessionWork();
    return {
      sessionId: session.id,
      name: session.name,
      agent: session.agent,
      updates: bridge.transcript(session.id).map((u) => u.update),
    };
  });

  server.addMethod("session/prompt", async (params) => {
    const prompt = promptText(params) ?? session.work?.prompt ?? "";
    const result = await enqueueSessionTurn(
      session,
      {
        prompt,
        event: session.work?.event,
      },
      { bridge, runHarness },
    );
    return {
      stopReason: result.stopReason,
      updates: bridge.drainUpdates(session.id).map((u) => u.update),
    };
  });

  server.addMethod("session/cancel", async () => null);

  return server;
}

export async function handleAcpRequest(
  bridge: AcpBridge,
  session: SessionRecord,
  req: JsonRpcRequest,
  runHarness: RunHarnessFn = runSessionHarness,
): Promise<JsonRpcResponse> {
  const parsed = jsonRpcRequestSchema.safeParse(req);
  if (!parsed.success) {
    return {
      jsonrpc: "2.0",
      id: (req as JsonRpcRequest)?.id ?? null,
      error: { code: JSONRPCErrorCode.InvalidRequest, message: "Invalid Request" },
    };
  }

  const server = createAcpServer(
    bridge as AcpBridgeInternal,
    session,
    runHarness,
  );
  const response = await server.receive(parsed.data);
  if (response === null) {
    return {
      jsonrpc: "2.0",
      id: parsed.data.id ?? null,
      error: { code: JSONRPCErrorCode.InvalidRequest, message: "Invalid Request" },
    };
  }
  return response as JsonRpcResponse;
}

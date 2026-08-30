/**
 * Minimal ACP (Agent Client Protocol) JSON-RPC bridge for kit runtime.
 * Full remote ACP transport is still evolving; this supervisor endpoint
 * accepts JSON-RPC over HTTPS so editors/CI can talk to a session.
 *
 * @see docs/superpowers/research/2026-08-30-agent-streaming-protocols.md
 */
import type { SessionRecord } from "./backends/types.ts";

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

export type AcpBridge = {
  drainUpdates(sessionId: string): AcpUpdate[];
  pushUpdate(sessionId: string, update: unknown): void;
};

export function createAcpBridge(): AcpBridge {
  const queues = new Map<string, AcpUpdate[]>();
  const workReplayed = new Set<string>();
  return {
    pushUpdate(sessionId, update) {
      const list = queues.get(sessionId) ?? [];
      list.push({ sessionId, update, at: new Date().toISOString() });
      queues.set(sessionId, list);
    },
    drainUpdates(sessionId) {
      const list = queues.get(sessionId) ?? [];
      queues.set(sessionId, []);
      return list;
    },
    /** @internal test helper */
    _workReplayed: workReplayed,
  } as AcpBridge & { _workReplayed: Set<string> };
}

export async function handleAcpRequest(
  bridge: AcpBridge,
  session: SessionRecord,
  req: JsonRpcRequest,
): Promise<JsonRpcResponse> {
  if (!req || typeof req !== "object" || typeof (req as JsonRpcRequest).method !== "string") {
    return {
      jsonrpc: "2.0",
      id: (req as JsonRpcRequest)?.id ?? null,
      error: { code: -32600, message: "Invalid Request: method required" },
    };
  }
  const id = req.id ?? null;

  switch (req.method) {
    case "initialize":
      return {
        jsonrpc: "2.0",
        id,
        result: {
          protocolVersion: 1,
          agentCapabilities: {
            loadSession: true,
            promptCapabilities: { image: false, audio: false, embeddedContext: true },
          },
          agentInfo: {
            name: "kit-runtime",
            version: "0.1.0",
            sessionId: session.id,
            agent: session.agent,
            backend: session.backend,
          },
        },
      };

    case "session/new":
    case "session/load": {
      const replayed = (bridge as AcpBridge & { _workReplayed?: Set<string> })._workReplayed;
      const already = replayed?.has(session.id);
      if (session.work?.prompt && !already) {
        replayed?.add(session.id);
        bridge.pushUpdate(session.id, {
          sessionUpdate: "user_message_chunk",
          content: { type: "text", text: session.work.prompt },
        });
        bridge.pushUpdate(session.id, {
          sessionUpdate: "agent_message_chunk",
          content: {
            type: "text",
            text: `[kit-runtime/${session.backend}] session ${session.name ?? session.id} ready for agent '${session.agent}'.`,
          },
        });
      }
      return {
        jsonrpc: "2.0",
        id,
        result: {
          sessionId: session.id,
          name: session.name,
          agent: session.agent,
          updates: bridge.drainUpdates(session.id).map((u) => u.update),
        },
      };
    }

    case "session/prompt": {
      const params = (req.params ?? {}) as { prompt?: unknown };
      bridge.pushUpdate(session.id, {
        sessionUpdate: "user_message_chunk",
        content: params.prompt ?? null,
      });
      bridge.pushUpdate(session.id, {
        sessionUpdate: "agent_message_chunk",
        content: {
          type: "text",
          text: "[kit-runtime] prompt accepted (harness bridge stub — no model yet).",
        },
      });
      return {
        jsonrpc: "2.0",
        id,
        result: {
          stopReason: "end_turn",
          updates: bridge.drainUpdates(session.id).map((u) => u.update),
        },
      };
    }

    case "session/cancel":
      return { jsonrpc: "2.0", id, result: null };

    default:
      return {
        jsonrpc: "2.0",
        id,
        error: { code: -32601, message: `Method not found: ${req.method}` },
      };
  }
}

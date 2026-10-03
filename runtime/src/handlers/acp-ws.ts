import type { SessionStore } from "../sessions.ts";
import type { SessionRecord } from "../backends/types.ts";
import {
  handleAcpRequest,
  sessionUpdateNotification,
  type AcpBridge,
  type JsonRpcRequest,
  type RunHarnessFn,
} from "../acp.ts";
import { bytesToUtf8 } from "../bytes.ts";
import { runSessionHarness } from "../harness-runner.ts";

export type AcpWs = {
  send: (data: string | ArrayBuffer | Uint8Array) => unknown;
  close: (code?: number, reason?: string) => unknown;
  data: { params: { id: string }; id?: string };
};

export type AcpWsDeps = {
  store: SessionStore;
  acp: AcpBridge;
  runHarness?: RunHarnessFn;
};

function sessionFor(
  store: SessionStore,
  idOrName: string,
): SessionRecord | undefined {
  return store.get(idOrName) ?? store.getByName(idOrName);
}

/** Subscribe to the session's raw ACP updates; returns unsubscribe. */
export function onAcpOpen(
  ws: AcpWs,
  deps: AcpWsDeps,
  opts: { replay?: boolean } = {},
): () => void {
  const session = sessionFor(deps.store, ws.data.params.id);
  if (!session) {
    ws.close(1008, "session gone");
    return () => {};
  }
  if (opts.replay) {
    for (const item of deps.acp.transcript(session.id)) {
      try {
        ws.send(
          JSON.stringify(sessionUpdateNotification(session.id, item.update)),
        );
      } catch {
        return () => {};
      }
    }
  }
  return deps.acp.subscribe(session.id, (update) => {
    try {
      ws.send(JSON.stringify(sessionUpdateNotification(session.id, update)));
    } catch {
      /* socket closed */
    }
  });
}

/** Handle one JSON-RPC message; replies only when the request has an id. */
export async function onAcpMessage(
  ws: AcpWs,
  deps: AcpWsDeps,
  message: unknown,
): Promise<void> {
  let request: JsonRpcRequest;
  try {
    request = JSON.parse(bytesToUtf8(message)) as JsonRpcRequest;
  } catch {
    try {
      ws.send(
        JSON.stringify({
          jsonrpc: "2.0",
          id: null,
          error: { code: -32700, message: "Parse error" },
        }),
      );
    } catch {
      /* socket closed */
    }
    return;
  }

  const session = sessionFor(deps.store, ws.data.params.id);
  if (!session) {
    ws.close(1008, "session gone");
    return;
  }

  let live = session;
  if (request.method === "session/prompt") {
    await deps.store.whenReady(session.id);
    live = deps.store.get(session.id) ?? session;
    if (live.status === "creating") {
      live = await deps.store.whenSettled(live.id);
    }
    if (live.status !== "running" && live.status !== "idle") {
      if (request.id != null) {
        try {
          ws.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: request.id,
              error: {
                code: -32000,
                message: `cannot use ACP while session is ${live.status}`,
              },
            }),
          );
        } catch {
          /* socket closed */
        }
      }
      return;
    }
  }

  const response = await handleAcpRequest(
    deps.acp,
    live,
    request,
    deps.runHarness ?? runSessionHarness,
  );
  if (request.id != null && response) {
    try {
      ws.send(JSON.stringify(response));
    } catch {
      /* socket closed */
    }
  }
}

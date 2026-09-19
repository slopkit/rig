import { constants as osConstants } from "node:os";
import {
  beginSessionTurn,
  completeSessionTurn,
  type AcpBridge,
  type RunHarnessFn,
} from "./acp.ts";
import type { SessionRecord } from "./backends/types.ts";
import {
  enqueueSessionWork,
  runSessionHarness,
  type HarnessRunResult,
} from "./harness-runner.ts";
import { recordTurnAnalytics } from "./analytics.ts";
import { getActiveSessionStore } from "./sessions.ts";

export type SessionWork = { prompt?: string; event?: unknown };

const SIGNAL_BY_NUMBER = new Map<number, string>(
  Object.entries(osConstants.signals).map(([name, num]) => [num, name]),
);

function signalNameForExit(code: number): string | undefined {
  if (!Number.isInteger(code) || code <= 128) return undefined;
  return SIGNAL_BY_NUMBER.get(code - 128);
}

function formatAgentExit(code: number): string {
  const name = signalNameForExit(code);
  if (name) return `agent process exited with status code ${code} (${name})`;
  return `agent process exited with status code ${code}`;
}

function fillEmptyErrorOutput(result: HarnessRunResult): HarnessRunResult {
  if (result.stopReason !== "error") return result;
  if (result.output.trim() !== "") return result;
  return { ...result, output: formatAgentExit(result.code) };
}

export async function enqueueSessionTurn(
  session: SessionRecord,
  work: SessionWork | undefined,
  deps: {
    bridge: AcpBridge;
    runHarness?: RunHarnessFn;
  },
): Promise<HarnessRunResult> {
  return enqueueSessionWork(session.id, async () => {
    const startedAt = Date.now();
    let firstResponseAt: number | undefined;
    await getActiveSessionStore()?.whenReady(session.id);
    beginSessionTurn(deps.bridge, session.id, work?.prompt ?? "");
    const run = deps.runHarness ?? runSessionHarness;
    const store = getActiveSessionStore();
    try {
      store?.setWork(session.id, work);
      store?.setTurnState(session.id, "in_flight");
      const result = await run(session, work, {
        onUpdate: (update) => {
          firstResponseAt ??= Date.now();
          deps.bridge.pushUpdate(session.id, update);
        },
      });
      const filled = fillEmptyErrorOutput(result);
      completeSessionTurn(deps.bridge, session.id, filled.output, filled.updates, {
        streamedUpdates: filled.streamedUpdates,
      });
      const endedAt = Date.now();
      recordTurnAnalytics(session, {
        promptCount: work?.prompt ? 1 : 0,
        responseCount: filled.output || filled.updates?.length ? 1 : 0,
        promptToFirstResponseDurationMs: Math.max(
          1,
          (firstResponseAt ?? endedAt) - startedAt,
        ),
        responseDurationMs: Math.max(1, endedAt - startedAt),
        result: filled.stopReason === "error" ? "failure" : "success",
      });
      return filled;
    } finally {
      store?.setTurnState(session.id, "idle");
    }
  });
}
